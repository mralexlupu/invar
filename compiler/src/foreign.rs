//! Calls to C functions in shared libraries.

use crate::check::{TypeInfo, TypeKindInfo};
use crate::types::Ty;
use crate::value::Value;
use libffi::middle::{Arg, Cif, CodePtr, Ret, Type};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
    fn give(&self, value: &Value, texts: &mut Vec<CString>) -> Result<[u8; 8], String> {
        let mut value = value.clone();
        while let Value::Distinct(_, inner) = &value {
            let inner = (**inner).clone();
            value = inner;
        }
        Ok(match &value {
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
            Value::Str(text) => {
                let text = CString::new(text.as_bytes()).map_err(|_| "C cannot take a text that contains a zero character".to_string())?;
                let address = text.as_ptr() as usize;
                texts.push(text);
                first(&address.to_ne_bytes())
            }
            _ => return Err("this value cannot be passed to C".into()),
        })
    }

    /// # Safety
    /// For text, the bytes must be NULL or the address of text that ends in a zero byte.
    unsafe fn take<'a>(&self, bytes: [u8; 8]) -> Result<Value<'a>, String> {
        let small = |n: usize| bytes[..n].to_vec();
        let address = usize::from_ne_bytes(bytes[..size_of::<usize>()].try_into().expect("the size of an address"));
        let mut value = match self.kind {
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
                return Err("returned NULL; add `?` to the type of its result".into());
            }
            Kind::Pointer => Value::Pointer(address),
            Kind::Text => {
                // SAFETY: the caller promises this, and the text is copied at once.
                let text = unsafe { CStr::from_ptr(address as *const c_char) };
                Value::text(text.to_str().map_err(|_| "returned text that is not UTF-8")?)
            }
        };
        for id in self.wraps.iter().rev() {
            value = Value::Distinct(*id, Rc::new(value));
        }
        Ok(value)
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
    params: Vec<CType>,
    result: CType,
}

/// What a declaration says about a C function.
pub(crate) struct Wanted<'w> {
    pub library: Option<&'w str>,
    pub symbol: &'w str,
    pub params: Vec<&'w Ty>,
    pub result: &'w Ty,
}

/// The libraries and functions that the program has used so far. Libraries stay loaded until the program ends,
/// because C code may leave things behind that need them.
pub(crate) struct Foreign {
    /// Libraries here are used before those of the system.
    folder: PathBuf,
    libraries: HashMap<Option<String>, ManuallyDrop<Library>>,
    functions: HashMap<usize, Ready>,
}

impl Foreign {
    pub fn new(folder: PathBuf) -> Self {
        Foreign { folder, libraries: HashMap::new(), functions: HashMap::new() }
    }

    /// Calls a function, which `id` stands for. `Err` says what went wrong.
    pub fn call<'a>(&mut self, id: usize, types: &[TypeInfo], wanted: impl FnOnce() -> Wanted<'a>, args: &[Value<'a>]) -> Result<Value<'a>, String> {
        if !self.functions.contains_key(&id) {
            let ready = self.find(types, &wanted())?;
            self.functions.insert(id, ready);
        }
        let ready = &self.functions[&id];
        let mut texts = Vec::new();
        // Numbers of 64 bits, so that each is aligned for any type.
        let mut cells = Vec::with_capacity(args.len());
        for (ty, value) in ready.params.iter().zip(args) {
            cells.push(u64::from_ne_bytes(ty.give(value, &mut texts)?));
        }
        assert_eq!(cells.len(), ready.params.len(), "the checker counts arguments");
        let given: Vec<Arg> = cells.iter().map(Arg::new).collect();
        let mut out = 0u64;
        // SAFETY: `layout` was made from the same types as `cells` and `out`, and `texts` lives until the end.
        // That these types match the C function is what the program promises by writing `unsafe`.
        unsafe {
            let ret = if ready.result.kind == Kind::Void { Ret::void() } else { Ret::new(&mut out) };
            ready.layout.call_return_into(ready.code, &given, ret);
            ready.result.take(out.to_ne_bytes())
        }
    }

    fn find(&mut self, types: &[TypeInfo], wanted: &Wanted) -> Result<Ready, String> {
        let c = |ty: &Ty| c_type(types, ty).map_err(String::from);
        let params = wanted.params.iter().map(|t| c(t)).collect::<Result<Vec<_>, _>>()?;
        let result = c(wanted.result)?;
        let layout = Cif::try_new(params.iter().map(CType::layout).collect::<Vec<_>>(), result.layout());
        let layout = layout.map_err(|_| "this function cannot be called on this system".to_string())?;
        let key = wanted.library.map(String::from);
        if !self.libraries.contains_key(&key) {
            let library = match wanted.library {
                Some(name) => open(&self.folder, name)?,
                None => standard()?,
            };
            self.libraries.insert(key.clone(), ManuallyDrop::new(library));
        }
        let mut address = symbol(&self.libraries[&key], wanted.symbol);
        if address.is_none() && wanted.library.is_none() && cfg!(target_os = "linux") {
            // Some systems keep the mathematical functions apart.
            let maths = Some("libm.so.6".to_string());
            if let std::collections::hash_map::Entry::Vacant(place) = self.libraries.entry(maths.clone())
                && let Ok(library) = open(Path::new(""), "libm.so.6")
            {
                place.insert(ManuallyDrop::new(library));
            }
            address = self.libraries.get(&maths).and_then(|l| symbol(l, wanted.symbol));
        }
        let Some(address) = address else {
            let place = wanted.library.map_or("C's standard library".to_string(), |l| format!("the library `{l}`"));
            return Err(format!("{place} has no function `{}`", wanted.symbol));
        };
        Ok(Ready { layout, code: CodePtr::from_ptr(address as *const _), params, result })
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
