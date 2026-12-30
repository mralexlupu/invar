//! Calls to C functions in shared libraries.

use crate::ast::{Function, ResultType};
use crate::check::{TypeInfo, TypeKindInfo, has_attribute};
use crate::types::Ty;
use crate::value::Value;
use libffi::middle::{Arg, Cif, CodePtr, Ret, Type};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The most room for text that C can get at once, in characters of its kind.
const MAX_ROOM: i128 = 1 << 28;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Void,
    Sized(&'static str),
    Float,
    Bool,
    Text,
    Pointer,
}

/// How a value is passed to C or comes back.
#[derive(Clone, Debug)]
pub(crate) struct CType {
    kind: Kind,
    /// NULL is `none`.
    optional: bool,
    /// The `distinct` types around it, from the outside in.
    wraps: Vec<usize>,
}

/// How C sees a type. Fails with advice if it has no such form.
pub(crate) fn c_type(types: &[TypeInfo], ty: &Ty) -> Result<CType, &'static str> {
    const OTHERS: &str = "use a sized number such as `Int32`, `Float`, `Bool`, `String` or `Pointer`";
    let (optional, mut ty) = if let Ty::Optional(inner) = ty { (true, &**inner) } else { (false, ty) };
    let mut wraps = Vec::new();
    while let Ty::Named(id) = ty {
        let TypeKindInfo::Distinct(base) = &types[*id].kind else { return Err(OTHERS) };
        if wraps.contains(id) {
            return Err(OTHERS);
        }
        wraps.push(*id);
        ty = base;
    }
    let kind = match ty {
        Ty::Void => Kind::Void,
        Ty::Sized(name) => Kind::Sized(name),
        Ty::Float => Kind::Float,
        Ty::Bool => Kind::Bool,
        Ty::Str => Kind::Text,
        Ty::Pointer => Kind::Pointer,
        // Already reported.
        Ty::Unknown => Kind::Void,
        Ty::Int => return Err("C's `int` is `Int32`; write `Int64` if the C type has 64 bits"),
        _ => return Err(OTHERS),
    };
    if optional && !matches!(kind, Kind::Text | Kind::Pointer | Kind::Void) {
        return Err("only a `String` or a `Pointer` can be missing in C");
    }
    Ok(CType { kind, optional, wraps })
}

pub(crate) fn is_text(types: &[TypeInfo], ty: &Ty) -> bool {
    c_type(types, ty).is_ok_and(|c| c.kind == Kind::Text)
}

/// What a call gives: the result, then everything that C filled in. A single value stands alone.
pub(crate) fn whole_result(result: Ty, outs: Vec<Ty>) -> Ty {
    let mut all: Vec<Ty> = std::iter::once(result).filter(|t| *t != Ty::Void).chain(outs).collect();
    if all.len() == 1 { all.remove(0) } else { Ty::Tuple(all) }
}

/// The parts that `whole_result` put together, without the result if there is none.
pub(crate) fn result_types<'t>(decl: &Function, whole: &'t Ty) -> Vec<&'t Ty> {
    match whole {
        Ty::Void => Vec::new(),
        Ty::Tuple(all) if decl.outs.len() + usize::from(matches!(decl.result, ResultType::Type(_))) > 1 => all.iter().collect(),
        one => vec![one],
    }
}

/// Text on its way to C, which must stay in place during the call.
#[derive(Default)]
struct Texts {
    narrow: Vec<CString>,
    wide: Vec<Vec<u16>>,
}

/// The value inside `distinct` types.
fn plain<'v, 'a>(mut value: &'v Value<'a>) -> &'v Value<'a> {
    while let Value::Distinct(_, inner) = value {
        value = inner;
    }
    value
}

impl CType {
    fn layout(&self) -> Type {
        match self.kind {
            Kind::Void => Type::void(),
            Kind::Sized("Int8") => Type::i8(),
            Kind::Sized("Int16") => Type::i16(),
            Kind::Sized("Int32") => Type::i32(),
            Kind::Sized("Int64") => Type::i64(),
            Kind::Sized("UInt8") | Kind::Bool => Type::u8(),
            Kind::Sized("UInt16") => Type::u16(),
            Kind::Sized("UInt32") => Type::u32(),
            Kind::Sized(_) => Type::u64(),
            Kind::Float => Type::f64(),
            Kind::Text | Kind::Pointer => Type::pointer(),
        }
    }

    /// The bytes that C gets. Text is kept in `texts`, which must outlive the call.
    fn give(&self, value: &Value, wide: bool, texts: &mut Texts) -> Result<[u8; 8], String> {
        Ok(match plain(value) {
            Value::None => first(&0usize.to_ne_bytes()),
            Value::Bool(b) => first(&[u8::from(*b)]),
            Value::Float(n) => n.to_ne_bytes(),
            Value::Pointer(address) => first(&address.to_ne_bytes()),
            // The value fits its type, so nothing is cut off.
            Value::Sized(name, n) => match *name {
                "Int8" | "UInt8" => first(&(*n as u8).to_ne_bytes()),
                "Int16" | "UInt16" => first(&(*n as u16).to_ne_bytes()),
                "Int32" | "UInt32" => first(&(*n as u32).to_ne_bytes()),
                _ => (*n as u64).to_ne_bytes(),
            },
            Value::Str(text) if text.contains('\0') => return Err("C cannot take a text that contains a zero character".into()),
            Value::Str(text) if wide => {
                let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
                let address = text.as_ptr() as usize;
                texts.wide.push(text);
                first(&address.to_ne_bytes())
            }
            Value::Str(text) => {
                let text = CString::new(text.as_bytes()).expect("checked above");
                let address = text.as_ptr() as usize;
                texts.narrow.push(text);
                first(&address.to_ne_bytes())
            }
            _ => return Err("this value cannot be passed to C".into()),
        })
    }

    /// # Safety
    /// For text, the bytes must be NULL or the address of text that ends in a zero, in UTF-16 if `wide`.
    unsafe fn take<'a>(&self, bytes: [u8; 8], wide: bool) -> Result<Value<'a>, String> {
        let small = |n: usize| bytes[..n].to_vec();
        let address = usize::from_ne_bytes(bytes[..size_of::<usize>()].try_into().expect("the size of an address"));
        let value = match self.kind {
            Kind::Void => return Ok(Value::Void),
            Kind::Bool => Value::Bool(bytes[0] != 0),
            Kind::Float => Value::Float(f64::from_ne_bytes(bytes)),
            Kind::Sized(name) => Value::Sized(
                name,
                match name {
                    "Int8" => i8::from_ne_bytes([bytes[0]]).into(),
                    "UInt8" => bytes[0].into(),
                    "Int16" => i16::from_ne_bytes(small(2).try_into().expect("two bytes")).into(),
                    "UInt16" => u16::from_ne_bytes(small(2).try_into().expect("two bytes")).into(),
                    "Int32" => i32::from_ne_bytes(small(4).try_into().expect("four bytes")).into(),
                    "UInt32" => u32::from_ne_bytes(small(4).try_into().expect("four bytes")).into(),
                    "Int64" => i64::from_ne_bytes(bytes).into(),
                    _ => u64::from_ne_bytes(bytes).into(),
                },
            ),
            Kind::Text | Kind::Pointer if address == 0 => {
                if self.optional {
                    return Ok(Value::None);
                }
                return Err("gave NULL; add `?` to its type".into());
            }
            Kind::Pointer => Value::Pointer(address),
            Kind::Text if wide => {
                let start = address as *const u16;
                // SAFETY: the caller promises that a zero follows, and the text is copied at once.
                let units: Vec<u16> = (0..).map(|i| unsafe { start.add(i).read_unaligned() }).take_while(|u| *u != 0).collect();
                Value::text(String::from_utf16(&units).map_err(|_| "gave text that is not UTF-16")?)
            }
            Kind::Text => {
                // SAFETY: the caller promises this, and the text is copied at once.
                let text = unsafe { CStr::from_ptr(address as *const c_char) };
                Value::text(text.to_str().map_err(|_| "gave text that is not UTF-8")?)
            }
        };
        Ok(self.wrap(value))
    }

    fn wrap<'a>(&self, value: Value<'a>) -> Value<'a> {
        self.wraps.iter().rev().fold(value, |value, id| Value::Distinct(*id, Rc::new(value)))
    }
}

/// Text that C put in a buffer: all of it up to a zero. If C cut it off within a character, that part is left out.
fn filled(units: &[u16], room: usize, wide: bool) -> Result<String, String> {
    if wide {
        let mut text = units[..room].split(|u| *u == 0).next().unwrap_or_default();
        if let [start @ .., 0xD800..=0xDBFF] = text {
            text = start;
        }
        return String::from_utf16(text).map_err(|_| "gave text that is not UTF-16".into());
    }
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_ne_bytes()).take(room).take_while(|b| *b != 0).collect();
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(text.into()),
        Err(e) if e.error_len().is_none() => Ok(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into()),
        Err(_) => Err("gave text that is not UTF-8".into()),
    }
}

fn first(bytes: &[u8]) -> [u8; 8] {
    let mut out = [0; 8];
    out[..bytes.len()].copy_from_slice(bytes);
    out
}

/// A C function that has been found.
struct Ready {
    layout: Cif,
    code: CodePtr,
    params: Vec<Passed>,
    result: CType,
    /// Its text is UTF-16.
    wide: bool,
}

/// What C gets for each of its parameters.
enum Passed {
    Value(CType),
    /// The address of a place for one value.
    Place(CType),
    /// The address of room for text. The number is the argument that says how much.
    Room(CType, usize),
}

/// What a declaration says about a C function.
pub(crate) struct Wanted<'w> {
    pub library: Option<&'w str>,
    pub decl: &'w Function,
    pub params: Vec<&'w Ty>,
    /// With what C fills in.
    pub result: &'w Ty,
}

/// The libraries and functions that the program has used so far. Libraries stay loaded until the program ends,
/// because C code may leave things behind that need them.
pub(crate) struct Foreign {
    /// Libraries here are used before those of the system.
    folder: PathBuf,
    libraries: HashMap<Option<String>, ManuallyDrop<Library>>,
    functions: HashMap<usize, Ready>,
    last_error: LastError,
}

impl Foreign {
    pub fn new(folder: PathBuf) -> Self {
        Foreign { folder, libraries: HashMap::new(), functions: HashMap::new(), last_error: LastError(0) }
    }

    /// Calls a function, which `id` stands for. `Err` says what went wrong.
    pub fn call<'a>(&mut self, id: usize, types: &[TypeInfo], wanted: impl FnOnce() -> Wanted<'a>, args: &[Value<'a>]) -> Result<Value<'a>, String> {
        if !self.functions.contains_key(&id) {
            let ready = self.find(types, &wanted())?;
            self.functions.insert(id, ready);
        }
        let ready = &self.functions[&id];
        let wide = ready.wide;
        let mut texts = Texts::default();
        // Numbers of 64 bits, so that each is aligned for any type. The lists do not grow later, which would move them.
        let mut places = vec![0u64; ready.params.len()];
        let mut rooms: Vec<Vec<u16>> = Vec::new();
        let mut cells = Vec::with_capacity(ready.params.len());
        let mut values = args.iter();
        for (i, param) in ready.params.iter().enumerate() {
            cells.push(match param {
                Passed::Value(ty) => {
                    let value = values.next().expect("the checker counts arguments");
                    u64::from_ne_bytes(ty.give(value, wide, &mut texts)?)
                }
                Passed::Place(_) => u64::from_ne_bytes(first(&(&raw mut places[i] as usize).to_ne_bytes())),
                Passed::Room(_, size) => {
                    // One more, so that text which fills it still ends.
                    let mut room = vec![0u16; room(&args[*size])? + 1];
                    let address = room.as_mut_ptr() as usize;
                    rooms.push(room);
                    u64::from_ne_bytes(first(&address.to_ne_bytes()))
                }
            });
        }
        let given: Vec<Arg> = cells.iter().map(Arg::new).collect();
        let mut out = 0u64;
        // SAFETY: `layout` was made from the same types as `cells` and `out`, and everything that `cells` points to
        // lives until the end. That these types match the C function is what the program promises by writing `unsafe`.
        unsafe {
            let ret = if ready.result.kind == Kind::Void { Ret::void() } else { Ret::new(&mut out) };
            self.last_error.restore();
            ready.layout.call_return_into(ready.code, &given, ret);
            self.last_error = LastError::now();
        }
        let mut results = Vec::new();
        if ready.result.kind != Kind::Void {
            // SAFETY: as above.
            results.push(unsafe { ready.result.take(out.to_ne_bytes(), wide) }?);
        }
        let mut rooms = rooms.iter();
        for (i, param) in ready.params.iter().enumerate() {
            match param {
                Passed::Value(_) => {}
                Passed::Place(ty) => {
                    // C wrote to it through its address.
                    // SAFETY: it is a valid place in a list, and `take` as above.
                    let bytes = unsafe { (&raw const places[i]).read_volatile() }.to_ne_bytes();
                    results.push(unsafe { ty.take(bytes, wide) }?);
                }
                Passed::Room(ty, size) => {
                    let text = filled(rooms.next().expect("one for each"), room(&args[*size])?, wide)?;
                    results.push(ty.wrap(Value::text(text)));
                }
            }
        }
        Ok(match results.len() {
            0 => Value::Void,
            1 => results.remove(0),
            _ => Value::Tuple(crate::value::parts(results)),
        })
    }

    fn find(&mut self, types: &[TypeInfo], wanted: &Wanted) -> Result<Ready, String> {
        let c = |ty: &Ty| c_type(types, ty).map_err(String::from);
        let decl = wanted.decl;
        let mut results = result_types(decl, wanted.result).into_iter();
        let result = match decl.result {
            ResultType::Type(_) => c(results.next().expect("it has one"))?,
            _ => c(&Ty::Void)?,
        };
        let mut params = wanted.params.iter().map(|t| c(t).map(Passed::Value)).collect::<Result<Vec<_>, _>>()?;
        for (i, (out, ty)) in decl.outs.iter().zip(results).enumerate() {
            let size = out.size.as_ref().map(|size| decl.params.iter().position(|p| p.name.text == size.text).expect("the checker found it"));
            params.insert(out.after + i, match size {
                Some(size) => Passed::Room(c(ty)?, size),
                None => Passed::Place(c(ty)?),
            });
        }
        let kinds = params.iter().map(|p| if let Passed::Value(ty) = p { ty.layout() } else { Type::pointer() });
        let layout = Cif::try_new(kinds.collect::<Vec<_>>(), result.layout());
        let layout = layout.map_err(|_| "this function cannot be called on this system".to_string())?;
        let name = decl.symbol.as_ref().unwrap_or(&decl.name).text.as_str();
        let key = wanted.library.map(String::from);
        if !self.libraries.contains_key(&key) {
            let library = match wanted.library {
                Some(library) => open(&self.folder, library)?,
                None => standard()?,
            };
            self.libraries.insert(key.clone(), ManuallyDrop::new(library));
        }
        let mut address = symbol(&self.libraries[&key], name);
        if address.is_none() && wanted.library.is_none() && cfg!(target_os = "linux") {
            // Some systems keep the mathematical functions apart.
            let maths = Some("libm.so.6".to_string());
            if let std::collections::hash_map::Entry::Vacant(place) = self.libraries.entry(maths.clone())
                && let Ok(library) = open(Path::new(""), "libm.so.6")
            {
                place.insert(ManuallyDrop::new(library));
            }
            address = self.libraries.get(&maths).and_then(|l| symbol(l, name));
        }
        let Some(address) = address else {
            let place = wanted.library.map_or("C's standard library".to_string(), |l| format!("the library `{l}`"));
            return Err(format!("{place} has no function `{}`", name));
        };
        Ok(Ready { layout, code: CodePtr::from_ptr(address as *const _), params, result, wide: has_attribute(decl, "utf16") })
    }
}

/// How much text fits, by an argument.
fn room(size: &Value) -> Result<usize, String> {
    match plain(size) {
        Value::Sized(_, n @ 0..=MAX_ROOM) => Ok(*n as usize),
        Value::Sized(_, n) => Err(format!("there cannot be room for {n} characters")),
        _ => Err("this is not a size".into()),
    }
}

/// What Windows remembers about the last failed call. The interpreter makes calls of its own between two calls of the
/// program, so this is put back before the next one, which may be `GetLastError`.
struct LastError(u32);

#[cfg(windows)]
impl LastError {
    fn now() -> Self {
        LastError(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32)
    }
    fn restore(&self) {
        unsafe extern "system" {
            safe fn SetLastError(code: u32);
        }
        SetLastError(self.0);
    }
}

#[cfg(not(windows))]
impl LastError {
    fn now() -> Self {
        LastError(0)
    }
    fn restore(&self) {
        let _ = self.0;
    }
}

fn symbol(library: &Library, name: &str) -> Option<usize> {
    // SAFETY: only the address is used here; `Foreign::call` explains when calling it is right.
    let address = unsafe { library.get::<*const std::ffi::c_void>(name).ok()?.try_as_raw_ptr()? } as usize;
    (address != 0).then_some(address)
}

/// `sqlite3` is `sqlite3.dll`, `libsqlite3.so` or `libsqlite3.dylib`. A name with an ending is used as it is.
fn file_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if [".dll", ".so", ".dylib", ".drv"].iter().any(|e| lower.ends_with(e)) || lower.contains(".so.") {
        return name.into();
    }
    format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
}

fn open(folder: &Path, name: &str) -> Result<Library, String> {
    let file = file_name(name);
    let near = std::path::absolute(folder.join(&file)).ok().filter(|p| p.is_file());
    let found = match &near {
        Some(path) => load(path, true),
        None => load(Path::new(&file), false),
    };
    found.map_err(|e| {
        let mut why = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(inner) = source {
            why = format!("{why}: {inner}");
            source = inner.source();
        }
        format!("cannot load the library `{name}`: {why}")
    })
}

// SAFETY, for all of these: loading a library runs its code, which the program accepts by calling it inside `unsafe`.

#[cfg(windows)]
fn load(path: &Path, near: bool) -> Result<Library, libloading::Error> {
    use libloading::os::windows as os;
    // Never the current folder, where anyone may have put a library with this name.
    let flags = os::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | if near { os::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR } else { 0 };
    unsafe { os::Library::load_with_flags(path, flags) }.map(Library::from)
}

#[cfg(not(windows))]
fn load(path: &Path, _near: bool) -> Result<Library, libloading::Error> {
    unsafe { Library::new(path) }
}

/// The library with C's own functions.
#[cfg(windows)]
fn standard() -> Result<Library, String> {
    use libloading::os::windows as os;
    unsafe { os::Library::load_with_flags("ucrtbase.dll", os::LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map(Library::from)
        .map_err(|e| format!("cannot load C's standard library: {e}"))
}

#[cfg(not(windows))]
fn standard() -> Result<Library, String> {
    Ok(libloading::os::unix::Library::this().into())
}
