//! Calls to C functions in shared libraries, and calls from there back into the program.

use crate::ast::{Function, Passing, ResultType};
use crate::check::{TypeInfo, TypeKindInfo, has_attribute};
use crate::run::Machine;
use crate::tasks::Hub;
use crate::types::Ty;
use crate::value::Value;
use libffi::low::ffi_cif;
use libffi::middle::{Arg, Cif, Closure, CodePtr, Ret, Type};
use libloading::Library;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;

/// The most room for text that C can get at once, in characters of its kind.
const MAX_ROOM: i128 = 1 << 28;
/// The most room for text inside `data`.
pub(crate) const MAX_FIELD: u32 = 65_536;

#[derive(Clone, Debug)]
enum Kind {
    Void,
    Sized(&'static str),
    Float,
    Bool,
    Text,
    Pointer,
    Struct(Rc<Structure>),
    Function(Rc<Callable>),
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

/// `data` with the layout of a C struct.
#[derive(Debug)]
struct Structure {
    id: usize,
    fields: Vec<Field>,
    size: usize,
    align: usize,
    /// Its text is UTF-16.
    wide: bool,
}

#[derive(Debug)]
struct Field {
    name: String,
    ty: CType,
    /// Where it starts.
    at: usize,
    /// It holds this much text itself, instead of an address.
    room: Option<usize>,
}

/// A function of the program that C calls.
#[derive(Debug)]
struct Callable {
    params: Vec<CType>,
    result: CType,
}

/// A type without what C does not see, if it is passed as a single number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CShape {
    Void,
    Sized(&'static str),
    Float,
    Bool,
    Text,
    Pointer,
}

/// Where a type is used, which decides what is possible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Role {
    /// An argument.
    Value,
    /// A function that C calls later too.
    Kept,
    /// An argument that C reads through its address.
    In,
    /// As `In`, but C may change it.
    Changed,
    /// Something that C fills in.
    Out,
    Result,
    /// A field of `data`.
    Field,
    /// What C passes to a function of the program.
    CallbackParam,
    /// What C gets from it.
    CallbackResult,
    /// What C gets from a function of a library that is made from the program.
    LibraryResult,
}

/// How C sees a type. Fails with advice if it has no such form.
pub(crate) fn c_type(types: &[TypeInfo], ty: &Ty, role: Role) -> Result<CType, String> {
    let found = c_type_inner(types, ty, role, &mut Vec::new())?;
    let advice = match (&found.kind, role) {
        (Kind::Function(_), Role::Value | Role::Kept | Role::Field) => return Ok(found),
        (_, Role::Kept) => "`keep` is only for functions",
        (Kind::Function(_), Role::In) => "a function is already an address; remove `in`",
        (_, Role::Changed | Role::Out | Role::Result | Role::CallbackParam) if found.holds_function() => "C cannot give a function; use `Pointer`",
        (Kind::Text, Role::In) => "text is already an address; remove `in`",
        (Kind::Text, Role::Changed) => "use `out String text[size]` for text that C fills in",
        (Kind::Function(_), Role::LibraryResult) => "a library cannot give C a function",
        (Kind::Text | Kind::Struct(_), Role::CallbackResult) => "a function for C gives a number, a `Bool`, a `Pointer` or nothing",
        _ => return Ok(found),
    };
    Err(advice.into())
}

fn c_type_inner(types: &[TypeInfo], ty: &Ty, role: Role, open: &mut Vec<usize>) -> Result<CType, String> {
    const OTHERS: &str = "use a sized number such as `Int32`, `Float`, `Bool`, `String`, `Pointer`, or `data` that is declared inside `extern \"C\"`";
    let (optional, mut ty) = if let Ty::Optional(inner) = ty { (true, &**inner) } else { (false, ty) };
    let mut wraps = Vec::new();
    while let Ty::Named(id) = ty {
        let TypeKindInfo::Distinct(base) = &types[*id].kind else { break };
        if wraps.contains(id) {
            return Err(OTHERS.into());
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
        Ty::Int => return Err("C's `int` is `Int32`; write `Int64` if the C type has 64 bits".into()),
        Ty::Named(id) => structure(types, *id, open)?,
        Ty::Func { params, result, fails, .. } => {
            if !fails.is_empty() {
                return Err("C cannot handle errors; catch them in the function".into());
            }
            let params = params.iter().map(|t| c_type(types, t, Role::CallbackParam)).collect::<Result<_, _>>()?;
            Kind::Function(Rc::new(Callable { params, result: c_type(types, result, Role::CallbackResult)? }))
        }
        _ => return Err(OTHERS.into()),
    };
    if optional && !matches!(kind, Kind::Text | Kind::Pointer | Kind::Function(_) | Kind::Void) && role != Role::In {
        return Err("only a `String`, a `Pointer` or a function can be missing in C".into());
    }
    Ok(CType { kind, optional, wraps })
}

fn structure(types: &[TypeInfo], id: usize, open: &mut Vec<usize>) -> Result<Kind, String> {
    let info = &types[id];
    let TypeKindInfo::Data(known) = &info.kind else { return Err("only `data` that is declared inside `extern \"C\"` has a form in C".into()) };
    let Some(decl) = &info.foreign else {
        return Err(format!("declare `{}` inside `extern \"C\" {{ ... }}`, so that its fields are laid out as in C", info.name));
    };
    if open.contains(&id) {
        return Err(format!("`{}` contains itself; use `Pointer?` for a link", info.name));
    }
    open.push(id);
    let wide = decl.foreign.iter().flatten().any(|a| a.text == "utf16");
    let (mut fields, mut size, mut align) = (Vec::new(), 0usize, 1);
    for (param, field) in decl.header.iter().zip(known) {
        let ty = match c_type_inner(types, &field.ty, Role::Field, open) {
            Ok(ty) => ty,
            Err(problem) if open.len() > 1 || problem.contains("contains itself") => return Err(problem),
            // Reported where the field is declared.
            Err(_) => return Ok(Kind::Void),
        };
        let room = param.room.map(|(n, _)| n as usize);
        let (field_size, field_align) = match room {
            Some(n) => (n * unit(wide), unit(wide)),
            None => (ty.size(), ty.align()),
        };
        let at = size.next_multiple_of(field_align);
        size = at + field_size;
        align = align.max(field_align);
        fields.push(Field { name: field.name.clone(), ty, at, room });
    }
    open.pop();
    Ok(Kind::Struct(Rc::new(Structure { id, fields, size: size.next_multiple_of(align), align, wide })))
}

/// The bytes of one character of text.
fn unit(wide: bool) -> usize {
    if wide { 2 } else { 1 }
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

/// What a call needs besides its arguments. It must stay in place during the call.
struct Supplies<'a> {
    narrow: Vec<CString>,
    wide: Vec<Vec<u16>>,
    callbacks: Vec<Callback<'a>>,
    current: Rc<Cell<*mut c_void>>,
}

/// Memory for C. Numbers of 64 bits, so that it is aligned for any type.
struct Block(Vec<u64>);

impl Block {
    fn new(size: usize) -> Self {
        Block(vec![0; size.div_ceil(8).max(1)])
    }
    fn bytes(&self) -> &[u8] {
        // SAFETY: any number is eight valid bytes.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), self.0.len() * 8) }
    }
    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and any bytes are valid numbers.
        unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.0.len() * 8) }
    }
    fn address(&mut self) -> usize {
        self.0.as_mut_ptr().expose_provenance()
    }
}

/// The value inside `distinct` types.
fn plain<'v, 'a>(mut value: &'v Value<'a>) -> &'v Value<'a> {
    while let Value::Distinct(_, inner) = value {
        value = inner;
    }
    value
}

fn no_zero(text: &str) -> Result<(), String> {
    if text.contains('\0') { Err("C cannot take a text that contains a zero character".into()) } else { Ok(()) }
}

impl CType {
    fn holds_function(&self) -> bool {
        match &self.kind {
            Kind::Function(_) => true,
            Kind::Struct(s) => s.fields.iter().any(|f| f.ty.holds_function()),
            _ => false,
        }
    }

    pub fn shape(&self) -> Option<CShape> {
        Some(match &self.kind {
            Kind::Void => CShape::Void,
            Kind::Sized(name) => CShape::Sized(name),
            Kind::Float => CShape::Float,
            Kind::Bool => CShape::Bool,
            Kind::Text => CShape::Text,
            Kind::Pointer => CShape::Pointer,
            Kind::Struct(_) | Kind::Function(_) => return None,
        })
    }

    /// The bytes that C gets for a result with a `shape`, as a number. `copy` makes text that C can keep.
    pub fn give_back(&self, value: &Value, copy: impl FnOnce(&str) -> usize) -> Result<u64, String> {
        if matches!(self.kind, Kind::Void) {
            return Ok(0);
        }
        if let Value::Str(text) = plain(value) {
            no_zero(text)?;
            return Ok(copy(text) as u64);
        }
        let mut supplies = Supplies { narrow: Vec::new(), wide: Vec::new(), callbacks: Vec::new(), current: Rc::default() };
        let mut bytes = [0; 8];
        self.give(value, false, false, &mut supplies, &mut bytes)?;
        Ok(u64::from_ne_bytes(bytes))
    }

    /// Whether `@utf16` on what uses this type says something about it. `data` has its own.
    pub fn has_text(&self) -> bool {
        match &self.kind {
            Kind::Text => true,
            Kind::Function(f) => f.params.iter().any(CType::has_text),
            _ => false,
        }
    }

    fn size(&self) -> usize {
        match &self.kind {
            Kind::Void => 0,
            Kind::Sized("Int8" | "UInt8") | Kind::Bool => 1,
            Kind::Sized("Int16" | "UInt16") => 2,
            Kind::Sized("Int32" | "UInt32") => 4,
            Kind::Sized(_) | Kind::Float => 8,
            Kind::Text | Kind::Pointer | Kind::Function(_) => size_of::<usize>(),
            Kind::Struct(s) => s.size,
        }
    }

    fn align(&self) -> usize {
        if let Kind::Struct(s) = &self.kind { s.align } else { self.size().max(1) }
    }

    fn layout(&self) -> Type {
        match &self.kind {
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
            Kind::Text | Kind::Pointer | Kind::Function(_) => Type::pointer(),
            Kind::Struct(s) => Type::structure(s.fields.iter().map(|f| match f.room {
                Some(n) => Type::structure(vec![if s.wide { Type::u16() } else { Type::u8() }; n]),
                None => f.ty.layout(),
            }).collect::<Vec<_>>()),
        }
    }

    /// Writes the bytes that C gets to the start of `out`. `keep` is for functions that C may call after this call.
    fn give<'a>(&self, value: &Value<'a>, wide: bool, keep: bool, supplies: &mut Supplies<'a>, out: &mut [u8]) -> Result<(), String> {
        let mut put = |bytes: &[u8]| out[..bytes.len()].copy_from_slice(bytes);
        match (plain(value), &self.kind) {
            (Value::None, _) => put(&0usize.to_ne_bytes()),
            (Value::Bool(b), _) => put(&[u8::from(*b)]),
            (Value::Float(n), _) => put(&n.to_ne_bytes()),
            (Value::Pointer(address), _) => put(&address.to_ne_bytes()),
            // The value fits its type, so nothing is cut off.
            (Value::Sized(name, n), _) => match *name {
                "Int8" | "UInt8" => put(&(*n as u8).to_ne_bytes()),
                "Int16" | "UInt16" => put(&(*n as u16).to_ne_bytes()),
                "Int32" | "UInt32" => put(&(*n as u32).to_ne_bytes()),
                _ => put(&(*n as u64).to_ne_bytes()),
            },
            (Value::Str(text), _) => {
                no_zero(text)?;
                let address = if wide {
                    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
                    let address = text.as_ptr() as usize;
                    supplies.wide.push(text);
                    address
                } else {
                    let text = CString::new(text.as_bytes()).expect("checked above");
                    let address = text.as_ptr() as usize;
                    supplies.narrow.push(text);
                    address
                };
                put(&address.to_ne_bytes());
            }
            (function @ Value::Func(_), Kind::Function(callable)) => {
                let callback = Callback::new(function.clone(), callable.clone(), wide, supplies.current.clone())?;
                put(&callback.address().to_ne_bytes());
                if keep {
                    // C may call it until the program ends.
                    std::mem::forget(callback);
                } else {
                    supplies.callbacks.push(callback);
                }
            }
            (Value::Data(_, values), Kind::Struct(structure)) => {
                for (field, value) in structure.fields.iter().zip(values.iter()) {
                    let place = &mut out[field.at..];
                    let Some(room) = field.room else {
                        // C usually copies `data` with functions in it, and calls them later.
                        field.ty.give(value, structure.wide, true, supplies, place)?;
                        continue;
                    };
                    let Value::Str(text) = plain(value) else { return Err("this value cannot be passed to C".into()) };
                    no_zero(text)?;
                    let bytes: Vec<u8> = if structure.wide { text.encode_utf16().flat_map(u16::to_ne_bytes).collect() } else { text.as_bytes().to_vec() };
                    let length = bytes.len() / unit(structure.wide);
                    if length >= room {
                        return Err(format!("the text for `{}` has a length of {length} in C, and only {} fits", field.name, room - 1));
                    }
                    place[..bytes.len()].copy_from_slice(&bytes);
                }
            }
            _ => return Err("this value cannot be passed to C".into()),
        }
        Ok(())
    }

    /// Reads a value from the start of `bytes`.
    ///
    /// # Safety
    /// Text in it must be NULL or the address of text that ends in a zero, in UTF-16 if `wide`.
    pub unsafe fn take<'a>(&self, bytes: &[u8], wide: bool) -> Result<Value<'a>, String> {
        fn some<const N: usize>(bytes: &[u8]) -> [u8; N] {
            bytes[..N].try_into().expect("this many bytes")
        }
        let value = match &self.kind {
            Kind::Void => return Ok(Value::Void),
            Kind::Bool => Value::Bool(bytes[0] != 0),
            Kind::Float => Value::Float(f64::from_ne_bytes(some(bytes))),
            Kind::Sized(name) => Value::Sized(
                name,
                match *name {
                    "Int8" => i8::from_ne_bytes(some(bytes)).into(),
                    "UInt8" => bytes[0].into(),
                    "Int16" => i16::from_ne_bytes(some(bytes)).into(),
                    "UInt16" => u16::from_ne_bytes(some(bytes)).into(),
                    "Int32" => i32::from_ne_bytes(some(bytes)).into(),
                    "UInt32" => u32::from_ne_bytes(some(bytes)).into(),
                    "Int64" => i64::from_ne_bytes(some(bytes)).into(),
                    _ => u64::from_ne_bytes(some(bytes)).into(),
                },
            ),
            Kind::Struct(structure) => {
                let mut values = Vec::new();
                for field in &structure.fields {
                    let place = &bytes[field.at..];
                    let value = match field.room {
                        Some(room) => filled(place, room, structure.wide).map(|t| field.ty.wrap(Value::text(t))),
                        // SAFETY: the caller promises it for all text inside.
                        None => unsafe { field.ty.take(place, structure.wide) },
                    };
                    values.push(value.map_err(|problem| format!("{problem} (in `{}`)", field.name))?);
                }
                Value::Data(structure.id, crate::value::parts(values))
            }
            Kind::Function(_) => return Err("gave a function".into()),
            Kind::Text | Kind::Pointer => {
                let address = usize::from_ne_bytes(some(bytes));
                if address == 0 {
                    return if self.optional { Ok(Value::None) } else { Err("gave NULL; add `?` to its type".into()) };
                }
                match self.kind {
                    Kind::Pointer => Value::Pointer(address),
                    _ if wide => {
                        let start = address as *const u16;
                        // SAFETY: the caller promises that a zero follows, and the text is copied at once.
                        let units: Vec<u16> = (0..).map(|i| unsafe { start.add(i).read_unaligned() }).take_while(|u| *u != 0).collect();
                        Value::text(String::from_utf16(&units).map_err(|_| "gave text that is not UTF-16")?)
                    }
                    _ => {
                        // SAFETY: as above.
                        let text = unsafe { CStr::from_ptr(address as *const c_char) };
                        Value::text(text.to_str().map_err(|_| "gave text that is not UTF-8")?)
                    }
                }
            }
        };
        Ok(self.wrap(value))
    }

    fn wrap<'a>(&self, value: Value<'a>) -> Value<'a> {
        self.wraps.iter().rev().fold(value, |value, id| Value::Distinct(*id, Arc::new(value)))
    }
}

/// Text that C put in a buffer: all of it up to a zero. If C cut it off within a character, that part is left out.
fn filled(bytes: &[u8], room: usize, wide: bool) -> Result<String, String> {
    if wide {
        let units = bytes.as_chunks().0.iter().take(room).map(|u| u16::from_ne_bytes(*u));
        let mut text: Vec<u16> = units.take_while(|u| *u != 0).collect();
        if let Some(0xD800..=0xDBFF) = text.last() {
            text.pop();
        }
        return String::from_utf16(&text).map_err(|_| "gave text that is not UTF-16".into());
    }
    let text = bytes[..room].split(|b| *b == 0).next().unwrap_or_default();
    match std::str::from_utf8(text) {
        Ok(text) => Ok(text.into()),
        Err(e) if e.error_len().is_none() => Ok(String::from_utf8_lossy(&text[..e.valid_up_to()]).into()),
        Err(_) => Err("gave text that is not UTF-8".into()),
    }
}

/// A function of the program with an address that C can call.
struct Callback<'a> {
    closure: Closure<'static>,
    held: *mut Held<'a>,
}

struct Held<'a> {
    function: Value<'a>,
    callable: Rc<Callable>,
    wide: bool,
    /// The machine, while a call to C is running.
    current: Rc<Cell<*mut c_void>>,
    thread: ThreadId,
}

impl<'a> Callback<'a> {
    fn new(function: Value<'a>, callable: Rc<Callable>, wide: bool, current: Rc<Cell<*mut c_void>>) -> Result<Self, String> {
        const PROBLEM: &str = "this system does not allow functions for C";
        let layout = Cif::try_new(callable.params.iter().map(CType::layout).collect::<Vec<_>>(), callable.result.layout());
        let layout = layout.map_err(|_| PROBLEM)?;
        let held = Box::into_raw(Box::new(Held { function, callable, wide, current, thread: std::thread::current().id() }));
        // SAFETY: `held` is freed only together with the closure. Its lifetime is that of the program's source, which
        // outlives every call to C.
        let shared: &'static Held<'static> = unsafe { &*held.cast() };
        match Closure::try_new(layout, called, shared) {
            Ok(closure) => Ok(Callback { closure, held }),
            Err(_) => {
                // SAFETY: nothing else has it.
                drop(unsafe { Box::from_raw(held) });
                Err(PROBLEM.into())
            }
        }
    }

    fn address(&self) -> usize {
        *self.closure.code_ptr() as usize
    }
}

impl Drop for Callback<'_> {
    fn drop(&mut self) {
        // SAFETY: `new` made it, and C no longer calls the closure.
        drop(unsafe { Box::from_raw(self.held) });
    }
}

/// What C really calls.
extern "C" fn called(_: &ffi_cif, result: &mut u64, args: *const *const c_void, held: &Held<'static>) {
    let stop = |why: &str| -> ! {
        eprintln!("error: C called a function of the program {why}, which is not possible");
        std::process::abort()
    };
    if held.thread != std::thread::current().id() {
        // During a call that runs apart, the program's thread is waiting for this.
        let relay = RELAY.get();
        // SAFETY: `Relay::run` put it there, and takes it away before it ends.
        match unsafe { relay.as_ref() } {
            Some(relay) if relay.thread == held.thread => return relay.ask(Request { result, args, held }),
            _ => stop("from another thread"),
        }
    }
    let machine = held.current.get();
    if machine.is_null() {
        stop("while no call to C was running");
    }
    // SAFETY: `Call::run` put the machine there, and leaves it alone until C returns. The rest comes from libffi.
    unsafe { answer(machine, result, args, held) };
    // Another task may have ended its call to C while the function waited.
    held.current.set(machine);
}

/// Runs a function of the program for C.
///
/// # Safety
/// `machine` is the `Machine` that made `held`, on its own thread, and nothing else uses it. C still waits for `result`,
/// and `args` are what it passed.
unsafe fn answer(machine: *mut c_void, result: &mut u64, args: *const *const c_void, held: &Held<'static>) {
    let machine: *mut Machine<'static, 'static> = machine.cast();
    let callable = held.callable.clone();
    let given = callable.params.iter().enumerate().map(|(i, ty)| {
        // SAFETY: libffi passes the address of each argument, and `callable` describes them as the program did.
        unsafe { ty.take(std::slice::from_raw_parts((*args.add(i)).cast(), ty.size()), held.wide) }
    });
    let given: Result<Vec<_>, _> = given.collect();
    // SAFETY: the caller promises it.
    let answer = unsafe { (*machine).called_from_c(&held.function, given) };
    if matches!(callable.result.kind, Kind::Void) {
        return;
    }
    // A small number fills the whole result, and C gets zero after a problem.
    *result = match answer.as_ref().map(plain) {
        Some(Value::Sized(_, n)) => *n as u64,
        Some(Value::Bool(b)) => u64::from(*b),
        Some(Value::Float(n)) => n.to_bits(),
        Some(Value::Pointer(address)) => *address as u64,
        _ => 0,
    };
}

/// C code on another thread calls a function of the program.
pub(crate) struct Request {
    result: *mut u64,
    args: *const *const c_void,
    held: *const Held<'static>,
}
// SAFETY: C waits while the program's thread uses these.
unsafe impl Send for Request {}

/// What a call that runs apart has to say.
pub(crate) enum News {
    Asks(Request),
    Done(LastError),
}

#[derive(Default)]
struct Exchange {
    news: Option<News>,
    answered: bool,
    /// Nobody answers any more.
    abandoned: bool,
    /// The thread uses nothing of the call any more.
    ended: bool,
}

/// Connects a call to C on a thread of its own with the thread of the program.
pub(crate) struct Relay {
    hub: Arc<Hub>,
    thread: ThreadId,
    exchange: Mutex<Exchange>,
    changed: Condvar,
}

thread_local! {
    /// On a thread that was made for a call to C: what connects it with the program.
    static RELAY: Cell<*const Relay> = const { Cell::new(std::ptr::null()) };
}

/// A call that goes to another thread.
pub(crate) struct Errand(*mut Call<'static>);
// SAFETY: the program's thread leaves the call alone until the other one is done with it.
unsafe impl Send for Errand {}

impl Relay {
    pub fn new(hub: Arc<Hub>) -> Arc<Self> {
        Arc::new(Relay { hub, thread: std::thread::current().id(), exchange: Mutex::default(), changed: Condvar::new() })
    }

    fn lock(&self) -> MutexGuard<'_, Exchange> {
        self.exchange.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Calls the C function, on the thread that this is called on.
    pub fn run(&self, errand: Errand) {
        RELAY.set(self);
        // SAFETY: whoever made the errand waits for the end of this. No text or value of the program is touched here.
        let error = unsafe { (*errand.0).invoke() };
        RELAY.set(std::ptr::null());
        {
            let mut exchange = self.lock();
            exchange.news = Some(News::Done(error));
            exchange.ended = true;
        }
        self.changed.notify_all();
        self.hub.poke();
    }

    /// Lets the program's thread run a function, and waits for that.
    fn ask(&self, request: Request) {
        // C gets zero if nobody answers.
        // SAFETY: libffi made room for the result.
        unsafe { *request.result = 0 };
        {
            let mut exchange = self.lock();
            if exchange.abandoned {
                return;
            }
            exchange.news = Some(News::Asks(request));
        }
        self.hub.poke();
        let mut exchange = self.lock();
        while !exchange.answered && !exchange.abandoned {
            exchange = self.changed.wait(exchange).unwrap_or_else(|e| e.into_inner());
        }
        exchange.answered = false;
    }

    /// What happened on the other thread, if anything did.
    pub fn news(&self) -> Option<News> {
        self.lock().news.take()
    }

    /// Does what C asks for.
    ///
    /// # Safety
    /// `machine` is the running `Machine`, and nothing uses it until this returns.
    pub unsafe fn serve(&self, request: Request, machine: *mut c_void) {
        // SAFETY: C waits in `ask`, so all of it is still there, and this is the thread that `held` belongs to.
        unsafe { answer(machine, &mut *request.result, request.args, &*request.held) };
        self.lock().answered = true;
        self.changed.notify_all();
    }
}

/// Holds this thread until C is done with a call, even if the runtime itself crashes.
pub(crate) struct Attendance(pub Arc<Relay>);
impl Drop for Attendance {
    fn drop(&mut self) {
        let mut exchange = self.0.lock();
        exchange.abandoned = true;
        self.0.changed.notify_all();
        while !exchange.ended {
            exchange = self.0.changed.wait(exchange).unwrap_or_else(|e| e.into_inner());
        }
    }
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
    /// The value, and whether it is a function to keep.
    Value(CType, bool),
    /// The address of a value. If C may change it, it is also a result.
    Address(CType, bool),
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

/// A call with everything that C needs, before and after it runs.
pub(crate) struct Call<'a> {
    ready: Rc<Ready>,
    /// What C gets for each parameter.
    cells: Vec<Block>,
    /// What the addresses among them point to.
    targets: Vec<Option<Block>>,
    result: Block,
    supplies: Supplies<'a>,
    last_error: Rc<Cell<LastError>>,
}

impl<'a> Call<'a> {
    /// # Safety
    /// `machine` is the running `Machine`, and nothing uses it until this returns, except functions that C calls.
    pub unsafe fn run(&mut self, machine: *mut c_void) {
        let outer = self.supplies.current.replace(machine);
        // SAFETY: the caller promises it.
        let error = unsafe { self.invoke() };
        self.last_error.set(error);
        self.supplies.current.set(outer);
    }

    /// The same call for another thread. It must be done with it before anything else uses this.
    pub fn errand(&mut self) -> Errand {
        Errand((&raw mut *self).cast())
    }

    pub fn set_last_error(&self, error: LastError) {
        self.last_error.set(error);
    }

    /// Uses nothing that belongs to the program's thread.
    unsafe fn invoke(&mut self) -> LastError {
        let given: Vec<Arg> = self.cells.iter().map(|c| Arg::new(&c.0[0])).collect();
        // SAFETY: `layout` was made from the same types as `cells` and `result`, and everything that `cells` points to
        // lives as long as this. That these types match the C function is what the program promises with `unsafe`.
        unsafe {
            let ret = if matches!(self.ready.result.kind, Kind::Void) { Ret::void() } else { Ret::new(&mut self.result.0[0]) };
            self.last_error.get().restore();
            self.ready.layout.call_return_into(self.ready.code, &given, ret);
            LastError::now()
        }
    }

    /// What the call gives.
    pub fn finish(self, args: &[Value<'a>]) -> Result<Value<'a>, String> {
        let wide = self.ready.wide;
        let mut results = Vec::new();
        if !matches!(self.ready.result.kind, Kind::Void) {
            // SAFETY: C gave it, and the program promises that it is what the declaration says.
            results.push(unsafe { self.ready.result.take(self.result.bytes(), wide) }?);
        }
        for (param, target) in self.ready.params.iter().zip(&self.targets) {
            let Some(target) = target else { continue };
            match param {
                Passed::Value(..) | Passed::Address(_, false) => {}
                // SAFETY: as above.
                Passed::Address(ty, true) | Passed::Place(ty) => results.push(unsafe { ty.take(target.bytes(), wide) }?),
                Passed::Room(ty, size) => results.push(ty.wrap(Value::text(filled(target.bytes(), room(&args[*size])?, wide)?))),
            }
        }
        Ok(match results.len() {
            0 => Value::Void,
            1 => results.remove(0),
            _ => Value::Tuple(crate::value::parts(results)),
        })
    }
}

/// The libraries and functions that the program has used so far. Libraries stay loaded until the program ends,
/// because C code may leave things behind that need them.
pub(crate) struct Foreign {
    /// Libraries here are used before those of the system.
    folder: PathBuf,
    libraries: HashMap<Option<String>, ManuallyDrop<Library>>,
    functions: HashMap<usize, Rc<Ready>>,
    last_error: Rc<Cell<LastError>>,
    /// The machine, while a call to C is running.
    current: Rc<Cell<*mut c_void>>,
}

impl Foreign {
    pub fn new(folder: PathBuf) -> Self {
        let current = Rc::new(Cell::new(std::ptr::null_mut()));
        Foreign { folder, libraries: HashMap::new(), functions: HashMap::new(), last_error: Rc::new(Cell::new(LastError(0))), current }
    }

    /// Gets a call to a function ready, which `id` stands for. `Err` says what went wrong.
    pub fn prepare<'a>(&mut self, id: usize, types: &[TypeInfo], wanted: impl FnOnce() -> Wanted<'a>, args: &[Value<'a>]) -> Result<Call<'a>, String> {
        if !self.functions.contains_key(&id) {
            let ready = self.find(types, &wanted())?;
            self.functions.insert(id, Rc::new(ready));
        }
        let ready = self.functions[&id].clone();
        let wide = ready.wide;
        let mut supplies = Supplies { narrow: Vec::new(), wide: Vec::new(), callbacks: Vec::new(), current: self.current.clone() };
        let (mut cells, mut targets) = (Vec::new(), Vec::new());
        let mut values = args.iter();
        let mut next = || values.next().expect("the checker counts arguments");
        for param in &ready.params {
            let mut target = match param {
                Passed::Value(ty, keep) => {
                    let mut cell = Block::new(ty.size());
                    ty.give(next(), wide, *keep, &mut supplies, cell.bytes_mut())?;
                    cells.push(cell);
                    targets.push(None);
                    continue;
                }
                Passed::Address(ty, _) => {
                    let value = next();
                    if ty.optional && !matches!(ty.kind, Kind::Pointer) && value.is_none() {
                        // `in Point? p` without a point.
                        cells.push(Block::new(size_of::<usize>()));
                        targets.push(None);
                        continue;
                    }
                    let mut target = Block::new(ty.size());
                    ty.give(value, wide, false, &mut supplies, target.bytes_mut())?;
                    target
                }
                Passed::Place(ty) => Block::new(ty.size()),
                // One more, so that text which fills it still ends.
                Passed::Room(_, size) => Block::new((room(&args[*size])? + 1) * unit(wide)),
            };
            let mut cell = Block::new(size_of::<usize>());
            cell.bytes_mut()[..size_of::<usize>()].copy_from_slice(&target.address().to_ne_bytes());
            cells.push(cell);
            targets.push(Some(target));
        }
        let result = Block::new(ready.result.size());
        Ok(Call { ready, cells, targets, result, supplies, last_error: self.last_error.clone() })
    }

    fn find(&mut self, types: &[TypeInfo], wanted: &Wanted) -> Result<Ready, String> {
        let decl = wanted.decl;
        let mut results = result_types(decl, wanted.result).into_iter();
        let result = match decl.result {
            ResultType::Type(_) => c_type(types, results.next().expect("it has one"), Role::Result)?,
            _ => c_type(types, &Ty::Void, Role::Result)?,
        };
        let mut params = Vec::new();
        for (ty, param) in wanted.params.iter().zip(&decl.params) {
            params.push(match param.passing {
                Passing::Plain => Passed::Value(c_type(types, ty, Role::Value)?, false),
                Passing::Keep => Passed::Value(c_type(types, ty, Role::Kept)?, true),
                Passing::In => Passed::Address(c_type(types, ty, Role::In)?, false),
                Passing::Ref => Passed::Address(c_type(types, ty, Role::Changed)?, true),
            });
        }
        for (i, (out, ty)) in decl.outs.iter().zip(results).filter(|(o, _)| o.changes.is_none()).enumerate() {
            let size = out.size.as_ref().map(|size| decl.params.iter().position(|p| p.name.text == size.text).expect("the checker found it"));
            params.insert(out.after + i, match size {
                Some(size) => Passed::Room(c_type(types, ty, Role::Value)?, size),
                None => Passed::Place(c_type(types, ty, Role::Out)?),
            });
        }
        let kinds = params.iter().map(|p| if let Passed::Value(ty, _) = p { ty.layout() } else { Type::pointer() });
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

/// What Windows remembers about the last failed call. The runtime makes calls of its own between two calls of the
/// program, so this is put back before the next one, which may be `GetLastError`.
#[derive(Clone, Copy)]
pub(crate) struct LastError(u32);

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
