//! What compiled programs call. `build.rs` compiles this file by itself, and `invar build --native` links it in.
//!
//! Text is written exactly as the interpreter writes it, because both use the same functions of Rust's library.

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

/// As much as the interpreter allows, and some more for this runtime's own needs.
const MAX_STACK: usize = 192 * 1024 * 1024;
const STACK_SIZE: usize = 256 * 1024 * 1024;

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

/// SAFETY: compiled code passes only text that it holds a reference to, and that text is always UTF-8.
unsafe fn read<'t>(text: *const Text) -> &'t str {
    unsafe { str::from_utf8_unchecked(std::slice::from_raw_parts(text.cast::<u8>().add(HEADER), (*text).length)) }
}

/// The lowest address that the program's stack may reach.
#[unsafe(no_mangle)]
pub static invar_stack_end: AtomicUsize = AtomicUsize::new(0);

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
    let run = move || {
        let here = 0u8;
        invar_stack_end.store((&raw const here as usize).saturating_sub(MAX_STACK), Ordering::Relaxed);
        program();
    };
    match std::thread::Builder::new().stack_size(STACK_SIZE).spawn(run) {
        Ok(thread) => {
            let _ = thread.join();
            let _ = std::io::stdout().flush();
            0
        }
        Err(error) => {
            eprintln!("error: cannot start the program: {error}");
            1
        }
    }
}

/// Ends the program because of a bug in it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_crash(message: *const Text) -> ! {
    stop(unsafe { read(message) })
}

fn stop(message: &str) -> ! {
    let _ = std::io::stdout().flush();
    let _ = writeln!(std::io::stderr(), "{message}");
    std::process::exit(1)
}

/// `problem` is the message for when this fails, with `\u{1}` where the reason goes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_print(text: *const Text, problem: *const Text) {
    let (text, problem) = unsafe { (read(text), read(problem)) };
    if let Err(error) = writeln!(std::io::stdout(), "{text}") {
        stop(&problem.replacen('\u{1}', &error.to_string(), 1));
    }
}

// ---------------------------------------------------------------- References

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_keep(text: *mut Text) {
    unsafe {
        if (*text).counter >= 0 {
            (*text).counter += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_drop(text: *mut Text) {
    unsafe {
        if (*text).counter < 0 {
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
