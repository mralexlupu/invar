//! A library for the tests in `tests/foreign.rs`. It has the kinds of functions that C libraries have.

use std::ffi::{CStr, c_char, c_void};

macro_rules! same {
    ($($name:ident: $ty:ty),*) => { $(
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(value: $ty) -> $ty {
            value
        }
    )* };
}
same!(same_i8: i8, same_i16: i16, same_i32: i32, same_i64: i64, same_u8: u8, same_u16: u16, same_u32: u32, same_u64: u64);
same!(same_double: f64, same_bool: bool, same_address: *const c_void);

/// More arguments than fit in registers, of all sizes.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn many(a: i8, b: f64, c: u16, d: f64, e: i32, f: i64, g: u8, h: f64, i: i16, j: u32, k: i64, l: f64, m: bool, n: i8) -> f64 {
    let whole = [a.into(), c.into(), e.into(), f, g.into(), i.into(), j.into(), k, m.into(), n.into()];
    let parts = [b, d, h, l];
    let sum = |values: &mut dyn Iterator<Item = f64>| values.enumerate().map(|(place, v)| v * (place + 1) as f64).sum::<f64>();
    sum(&mut whole.iter().map(|w| *w as f64)) + 1000.0 * sum(&mut parts.iter().copied())
}

/// # Safety
/// `text` is NULL or ends in a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_length(text: *const c_char) -> i32 {
    if text.is_null() { -1 } else { unsafe { CStr::from_ptr(text) }.to_bytes().len() as i32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn some_text(which: i32) -> *const c_char {
    match which {
        0 => std::ptr::null(),
        1 => c"grüße".as_ptr(),
        2 => c"".as_ptr(),
        _ => c"\xff".as_ptr(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn CounterNew(start: i32) -> *mut i32 {
    if start < 0 { std::ptr::null_mut() } else { Box::into_raw(Box::new(start)) }
}

/// # Safety
/// `counter` came from `CounterNew` and is not freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn counter_add(counter: *mut i32, n: i32) -> i32 {
    unsafe {
        *counter += n;
        *counter
    }
}

/// # Safety
/// As for `counter_add`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn counter_free(counter: *mut i32) {
    drop(unsafe { Box::from_raw(counter) });
}
