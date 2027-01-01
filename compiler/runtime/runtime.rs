//! What compiled programs call. `build.rs` compiles this file by itself, and `invar build --native` links it in.
//!
//! Text is written exactly as the interpreter writes it, because both use the same functions of Rust's library.

mod circles;
mod collections;
#[allow(dead_code)]
#[path = "../src/dates.rs"]
mod dates;
#[allow(dead_code)]
#[path = "../src/decimal.rs"]
mod decimal;
mod entities;
#[allow(dead_code)]
#[path = "../src/hub.rs"]
mod hub;
mod json;
#[allow(dead_code)]
#[path = "../src/json_text.rs"]
mod json_text;
mod numbers;
#[allow(dead_code)]
#[path = "../src/shapes.rs"]
mod shapes;
mod parcels;
mod sha256;
mod sqlite;
mod stacks;
#[allow(dead_code)]
#[path = "../src/storage.rs"]
mod storage;
mod stores;
mod tasks;
#[path = "../src/walk.rs"]
mod walk;

// What only the version of the runtime for programs with windows has. In tests, the windows are somewhere else.
#[cfg(any(feature = "window", feature = "remote"))]
#[path = "../src/fields.rs"]
mod fields;
#[cfg(any(feature = "window", feature = "remote"))]
#[allow(dead_code)]
#[path = "../src/ui.rs"]
mod ui;
#[cfg(any(feature = "window", feature = "remote"))]
mod windows;
#[cfg(feature = "window")]
#[path = "../src/desktop.rs"]
mod desktop;
#[cfg(feature = "remote")]
#[allow(dead_code)]
#[path = "../src/remote.rs"]
mod remote;
/// As the toolkit knows this crate when it is part of the compiler.
#[cfg(feature = "window")]
extern crate self as invar;

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::Cell;
use std::io::Write;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

/// As much as the interpreter allows, and some more for this runtime's own needs.
const MAX_STACK: usize = 192 * 1024 * 1024;
const STACK_SIZE: usize = 256 * 1024 * 1024;
const TASK_STACK: usize = 64 * 1024 * 1024;

/// A piece of text: this, and then its bytes.
#[repr(C)]
pub struct Text {
    /// Negative for text that is part of the program and is never freed.
    counter: i64,
    length: usize,
}

const HEADER: usize = size_of::<Text>();

fn layout(length: usize) -> Layout {
    Layout::from_size_align(HEADER + length, align_of::<Text>()).expect("the text is too long")
}

fn make(parts: &[&str]) -> *mut Text {
    let mut parts = parts.iter().map(|p| p.as_bytes());
    // Nearly all have only a few.
    match parts.len() {
        1 => make_bytes(&[parts.next().unwrap_or_default()]),
        _ => make_bytes(&parts.collect::<Vec<_>>()),
    }
}

fn make_bytes(parts: &[&[u8]]) -> *mut Text {
    let length = parts.iter().map(|p| p.len()).sum();
    let layout = layout(length);
    // SAFETY: the block has room for the header and all parts.
    unsafe {
        let text = alloc(layout).cast::<Text>();
        if text.is_null() {
            handle_alloc_error(layout);
        }
        text.write(Text { counter: 1, length });
        let mut at = text.cast::<u8>().add(HEADER);
        for part in parts {
            at.copy_from_nonoverlapping(part.as_ptr(), part.len());
            at = at.add(part.len());
        }
        text
    }
}

/// The bytes of a text, or of a value of `Bytes`, which looks the same.
unsafe fn raw<'t>(text: *const Text) -> &'t [u8] {
    unsafe { std::slice::from_raw_parts(text.cast::<u8>().add(HEADER), (*text).length) }
}

/// SAFETY: compiled code passes only text that it holds a reference to, and that text is always UTF-8.
unsafe fn read<'t>(text: *const Text) -> &'t str {
    unsafe { str::from_utf8_unchecked(raw(text)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_start(program: extern "C" fn()) -> i32 {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn signal(number: i32, handler: usize) -> usize;
        }
        const SIGPIPE: i32 = 13;
        const SIG_IGN: usize = 1;
        // Writing to a closed pipe is an error that the program reports, and not a silent end.
        unsafe { signal(SIGPIPE, SIG_IGN) };
    }
    let problem = Arc::new(Mutex::new(None));
    let slot = problem.clone();
    let run = move || {
        tasks::begin_program();
        program();
        let _ = std::io::stdout().flush();
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = stores::finish(None);
        tasks::end_thread();
    };
    let thread = std::thread::Builder::new().stack_size(STACK_SIZE);
    #[cfg(any(feature = "window", feature = "remote"))]
    let done = windows::start_with(|run| thread.spawn(run), run);
    #[cfg(not(any(feature = "window", feature = "remote")))]
    let done = thread.spawn(run).map(|thread| drop(thread.join()));
    if let Err(error) = done {
        eprintln!("error: cannot start the program: {error}");
        return 1;
    }
    let problem = problem.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(problem) = &problem {
        eprintln!("{problem}");
    }
    i32::from(problem.is_some())
}

/// Ends the program because of a bug in it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_crash(message: *const Text) -> ! {
    stop(unsafe { read(message) })
}

/// As `crash_now`, after the other tasks have cleaned up.
fn stop(message: &str) -> ! {
    tasks::crash(message)
}

fn crash_now(message: &str) -> ! {
    let _ = std::io::stdout().flush();
    // What was done before still counts.
    let message = stores::finish(Some(message.into())).unwrap_or_default();
    let _ = writeln!(std::io::stderr(), "{message}");
    std::process::exit(1)
}

/// As `invar_crash`, for a message with up to three numbers, which go where it has `\u{1}`, `\u{2}` and `\u{3}`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_crash_numbers(message: *const Text, a: i64, b: i64, c: i64) -> ! {
    stop(&unsafe { read(message) }.replacen('\u{1}', &a.to_string(), 1).replacen('\u{2}', &b.to_string(), 1).replacen('\u{3}', &c.to_string(), 1))
}

/// `problem` is the message for when this fails, with `\u{1}` where the reason goes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_print(text: *const Text, problem: *const Text) {
    let (text, problem) = unsafe { (read(text), read(problem)) };
    if let Err(error) = writeln!(std::io::stdout(), "{text}") {
        stop(&problem.replacen('\u{1}', &error.to_string(), 1));
    }
}

/// Ends the program because of an error that nothing caught. `problem` has `\u{1}` where the error goes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_fail(error: *const Text, problem: *const Text) -> ! {
    let (error, problem) = unsafe { (read(error), read(problem)) };
    stop(&problem.replacen('\u{1}', error, 1))
}

// ---------------------------------------------------------------- References

/// A value of `data` or an enum: this, and then its fields.
#[repr(C)]
pub struct Object {
    /// As that of `Text`, and in the same place. Once it has no references left, this is the next object to free.
    counter: i64,
    kind: &'static Kind,
}

/// What compiled code says about a `data` type or a variant.
#[repr(C)]
pub struct Kind {
    drop_fields: unsafe extern "C" fn(*mut Object),
    /// Counts one more reference for each field. `None` if an object of this kind is never copied this way.
    keep_fields: Option<unsafe extern "C" fn(*mut Object)>,
    show: unsafe extern "C" fn(*const Object) -> *mut Text,
    /// For two objects of this kind.
    equal: unsafe extern "C" fn(*const Object, *const Object) -> bool,
    hash: unsafe extern "C" fn(*const Object) -> u64,
    size: usize,
    /// The number of the type, which is the same for all variants of an enum.
    id: i64,
    /// For a collection, the types of its elements, or of its keys and values.
    first: *const collections::Type,
    second: *const collections::Type,
    /// For an entity, what its type is like.
    entity: *const entities::Info,
    /// The places of the fields that are objects or `none`.
    links: *const usize,
    link_count: usize,
    /// For an entity or box: what drops only what it holds, and where that starts.
    drop_contents: Option<unsafe extern "C" fn(*mut Object)>,
    start: usize,
    /// For an error: where its `message` is, which is all that the user of a program sees. 0 if it has none.
    #[allow(dead_code)]
    message: usize,
    /// How many places of texts follow those in `links`.
    text_count: usize,
}

// The `id` of kinds that are not declared types.
/// A closure, or the box of a variable that one uses.
const FUNCTION: i64 = -2;
const LIST: i64 = -3;
const MAP: i64 = -4;
/// A task, or something that tasks share.
const HANDLE: i64 = -5;

/// Calls a function with every object that an object holds itself. Some may be null.
unsafe fn for_each_held(object: *const Object, mut work: impl FnMut(*const Object)) {
    unsafe {
        let kind = (*object).kind;
        match kind.id {
            LIST => (*object.cast::<collections::List>()).for_each_held(&mut work),
            MAP => (*object.cast::<collections::Map>()).for_each_held(&mut work),
            HANDLE => tasks::held_by_handle(object, &mut work),
            _ => {
                for i in 0..kind.link_count {
                    work(*object.cast::<u8>().add(*kind.links.add(i)).cast::<*const Object>());
                }
            }
        }
    }
}

fn object_layout(size: usize) -> Layout {
    // Enough for the widest fields.
    Layout::from_size_align(size, 16).expect("the object is too large")
}

/// The fields have no values yet.
#[unsafe(no_mangle)]
pub extern "C" fn invar_make_object(kind: &'static Kind) -> *mut Object {
    let layout = object_layout(kind.size);
    // SAFETY: the size includes the header.
    unsafe {
        let object = alloc(layout).cast::<Object>();
        if object.is_null() {
            handle_alloc_error(layout);
        }
        object.write(Object { counter: 1, kind });
        object
    }
}

thread_local! {
    /// Objects without references, each of which leads to the next.
    static UNUSED: Cell<*mut Object> = const { Cell::new(null_mut()) };
    static IS_FREEING: Cell<bool> = const { Cell::new(false) };
}

/// Does nothing for `none`. Objects are freed one after another and not within each other, so a long chain of them needs
/// no more stack than a short one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_drop_object(object: *mut Object) {
    unsafe {
        if object.is_null() || (*object).counter < 0 {
            return;
        }
        (*object).counter -= 1;
        if (*object).counter > 0 {
            return;
        }
        (*object).counter = UNUSED.replace(object) as i64;
        if IS_FREEING.replace(true) {
            return;
        }
        loop {
            let next = UNUSED.get();
            if next.is_null() {
                break;
            }
            UNUSED.set((*next).counter as *mut Object);
            let kind = (*next).kind;
            (kind.drop_fields)(next);
            dealloc(next.cast(), object_layout(kind.size));
        }
        IS_FREEING.set(false);
    }
}

/// The same object, or a copy if somebody else holds it too. Takes it over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_unique_object(object: *mut Object) -> *mut Object {
    unsafe {
        if (*object).counter == 1 {
            return object;
        }
        let kind = (*object).kind;
        let new = invar_make_object(kind);
        new.cast::<u8>().copy_from_nonoverlapping(object.cast(), kind.size);
        (*new).counter = 1;
        if let Some(keep_fields) = kind.keep_fields {
            keep_fields(new);
        }
        invar_drop_object(object);
        new
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_show_object(object: *const Object) -> *mut Text {
    unsafe { ((*object).kind.show)(object) }
}

/// Either may be `none`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_same_object(a: *const Object, b: *const Object) -> bool {
    unsafe {
        if a.is_null() || b.is_null() {
            return a == b;
        }
        std::ptr::eq((*a).kind, (*b).kind) && ((*a).kind.equal)(a, b)
    }
}

/// Either may be `none`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_same_text(a: *const Text, b: *const Text) -> bool {
    unsafe { if a.is_null() || b.is_null() { a == b } else { read(a) == read(b) } }
}

/// For text and objects, which both start with their counter, and for `none`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_keep(counter: *mut i64) {
    unsafe {
        if !counter.is_null() && *counter >= 0 {
            *counter += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_drop(text: *mut Text) {
    unsafe {
        if text.is_null() || (*text).counter < 0 {
            return;
        }
        (*text).counter -= 1;
        if (*text).counter == 0 {
            dealloc(text.cast(), layout((*text).length));
        }
    }
}

// ---------------------------------------------------------------- Writing values as text

#[unsafe(no_mangle)]
pub extern "C" fn invar_show_int(n: i64) -> *mut Text {
    make(&[&n.to_string()])
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_show_unsigned(n: u64) -> *mut Text {
    make(&[&n.to_string()])
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_show_float(n: f64) -> *mut Text {
    make(&[&format!("{n:?}")])
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_show_bool(b: bool) -> *mut Text {
    make(&[if b { "true" } else { "false" }])
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_show_char(c: u32) -> *mut Text {
    make(&[char::from_u32(c).unwrap_or_default().encode_utf8(&mut [0; 4])])
}

/// As it is written inside other values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_quote_text(text: *const Text) -> *mut Text {
    make(&[&format!("{:?}", unsafe { read(text) })])
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_quote_char(c: u32) -> *mut Text {
    make(&[&format!("{:?}", char::from_u32(c).unwrap_or_default())])
}

// ---------------------------------------------------------------- Reading numbers

/// Whether the text is a whole number in this range, which is then put in `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_parse_whole(text: *const Text, low: i64, high: u64, out: *mut i64) -> bool {
    let number = unsafe { read(text) }.parse::<i128>().ok().filter(|n| (i128::from(low)..=i128::from(high)).contains(n));
    unsafe { *out = number.unwrap_or(0) as i64 };
    number.is_some()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_parse_float(text: *const Text, out: *mut f64) -> bool {
    let text = unsafe { read(text) };
    // Rust also reads words such as `inf`.
    let plain = text.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
    let number = text.parse::<f64>().ok().filter(|n| plain && n.is_finite());
    unsafe { *out = number.unwrap_or(0.0) };
    number.is_some()
}

// ---------------------------------------------------------------- Files

/// Puts the text in `out`, or what went wrong.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_read_text(path: *const Text, out: *mut *mut Text) -> bool {
    let path = unsafe { read(path) };
    let from = path.to_string();
    let result = tasks::blocking(move || std::fs::read_to_string(from));
    let text = match &result {
        Ok(text) => make(&[text]),
        Err(error) => make(&[&format!("cannot read {path}: {error}")]),
    };
    unsafe { *out = text };
    result.is_ok()
}
/// Puts what went wrong in `out`, if anything did.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_write_text(path: *const Text, text: *const Text, out: *mut *mut Text) -> bool {
    let (path, text) = unsafe { (read(path), read(text)) };
    let (to, text) = (path.to_string(), text.to_string());
    match tasks::blocking(move || std::fs::write(to, text)) {
        Ok(()) => true,
        Err(error) => {
            unsafe { *out = make(&[&format!("cannot write {path}: {error}")]) };
            false
        }
    }
}

/// As `invar_read_text`, for a value of `Bytes`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_read_bytes(path: *const Text, out: *mut *mut Text) -> bool {
    let path = unsafe { read(path) };
    let from = path.to_string();
    let result = tasks::blocking(move || std::fs::read(from));
    let made = match &result {
        Ok(bytes) => make_bytes(&[bytes]),
        Err(error) => make(&[&format!("cannot read {path}: {error}")]),
    };
    unsafe { *out = made };
    result.is_ok()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_byte_count(bytes: *const Text) -> i64 {
    unsafe { raw(bytes) }.len() as i64
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_sha256(bytes: *const Text) -> *mut Text {
    make_bytes(&[&sha256::sha256(unsafe { raw(bytes) })])
}
/// Two digits for each byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_hex(bytes: *const Text) -> *mut Text {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digits: Vec<u8> = unsafe { raw(bytes) }.iter().flat_map(|b| [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 15)]]).collect();
    make_bytes(&[&digits])
}
/// Every file in a folder and the folders inside it. `kind` is that of `String[]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_walk(folder: *const Text, kind: &'static Kind) -> *mut collections::List {
    let (folder, token) = (unsafe { read(folder) }.to_string(), tasks::token());
    let found = tasks::blocking(move || walk::find_files(folder, &token));
    collections::texts(kind, found.iter().map(String::as_str))
}

// ---------------------------------------------------------------- Text

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_join(parts: *const *const Text, count: usize) -> *mut Text {
    let parts: Vec<&str> = unsafe { std::slice::from_raw_parts(parts, count).iter().map(|p| read(*p)).collect() };
    make(&parts)
}
/// Negative, zero or positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_compare(a: *const Text, b: *const Text) -> i32 {
    unsafe { read(a).cmp(read(b)) as i32 }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_length(text: *const Text) -> i64 {
    unsafe { read(text).chars().count() as i64 }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_is_empty(text: *const Text) -> bool {
    unsafe { read(text).is_empty() }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_is_blank(text: *const Text) -> bool {
    unsafe { read(text).trim().is_empty() }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_contains(text: *const Text, part: *const Text) -> bool {
    unsafe { read(text).contains(read(part)) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_starts_with(text: *const Text, part: *const Text) -> bool {
    unsafe { read(text).starts_with(read(part)) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_ends_with(text: *const Text, part: *const Text) -> bool {
    unsafe { read(text).ends_with(read(part)) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_lowercase(text: *const Text) -> *mut Text {
    unsafe { make(&[&read(text).to_lowercase()]) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_uppercase(text: *const Text) -> *mut Text {
    unsafe { make(&[&read(text).to_uppercase()]) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_trim(text: *const Text) -> *mut Text {
    unsafe { make(&[read(text).trim()]) }
}
/// `old` is not empty.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_replace(text: *const Text, old: *const Text, new: *const Text) -> *mut Text {
    unsafe { make(&[&read(text).replace(read(old), read(new))]) }
}
