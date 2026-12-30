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

/// # Safety
/// `small` and `half` can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn halves(value: i32, small: *mut i8, half: *mut f64) -> bool {
    unsafe {
        *small = value as i8;
        *half = f64::from(value) / 2.0;
    }
    value < 0
}

/// # Safety
/// `value` can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fill_i64(value: *mut i64) {
    unsafe { *value = -1_234_567_890_123 };
}

/// # Safety
/// `counter` can be written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn counter_open(start: i32, counter: *mut *mut i32) -> i32 {
    let made = CounterNew(start);
    unsafe { *counter = made };
    if made.is_null() { -1 } else { 0 }
}

/// Copies units up to a zero, without one at the end if there is no room for it. Returns how many.
unsafe fn copy<T: Copy + PartialEq + Default>(from: *const T, to: *mut T, size: i32) -> i32 {
    for i in 0..size {
        let unit = unsafe { *from.offset(i as isize) };
        unsafe { *to.offset(i as isize) = unit };
        if unit == T::default() {
            return i;
        }
    }
    size
}

/// # Safety
/// `from` ends in a zero, and `to` has room for `size` units.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copy_text(from: *const u8, to: *mut u8, size: i32) -> i32 {
    unsafe { copy(from, to, size) }
}

/// # Safety
/// As for `copy_text`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copy_text16(from: *const u16, to: *mut u16, size: i32) -> i32 {
    unsafe { copy(from, to, size) }
}

/// # Safety
/// `text` is NULL or ends in a zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wide_length(text: *const u16) -> i32 {
    if text.is_null() {
        return -1;
    }
    (0..).find(|i| unsafe { *text.offset(*i as isize) } == 0).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub extern "C" fn some_wide(which: i32) -> *const u16 {
    // `ș` and a face, and then half of the face.
    static TEXTS: [[u16; 4]; 2] = [[0x219, 0xD83D, 0xDE42, 0], [0xDE42, 0, 0, 0]];
    match which {
        0 => std::ptr::null(),
        1 => TEXTS[0].as_ptr(),
        _ => TEXTS[1].as_ptr(),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Point {
    x: i32,
    y: i32,
}

/// Has gaps between its fields.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Mixed {
    a: i8,
    b: f64,
    c: i16,
    inner: Point,
    d: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn swap(p: Point) -> Point {
    Point { x: p.y, y: p.x }
}

#[unsafe(no_mangle)]
pub extern "C" fn change_mixed(before: i32, m: Mixed, after: i32) -> Mixed {
    Mixed { a: m.a + 1, b: m.b * 2.0, c: m.c - 1, inner: Point { x: before, y: after + m.inner.x }, d: !m.d }
}

/// # Safety
/// `p` is NULL or a valid address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sum_at(p: *const Point) -> i32 {
    if p.is_null() { -1 } else { unsafe { (*p).x + (*p).y } }
}

/// # Safety
/// `count` and `p` are valid addresses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn grow(count: *mut i32, p: *mut Point, made: *mut Mixed) {
    unsafe {
        *count += 1;
        (*p).x *= 10;
        *made = Mixed { a: -1, b: 0.5, c: -300, inner: *p, d: true };
    }
}

#[repr(C)]
pub struct Card {
    size: u32,
    name: [u16; 6],
    note: *const u16,
    code: [u16; 3],
}

/// Turns the name around. Fails if the size is wrong, as many Windows functions do.
///
/// # Safety
/// `card` is a valid address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn turn_card(card: *mut Card) -> bool {
    let card = unsafe { &mut *card };
    if card.size as usize != size_of::<Card>() {
        return false;
    }
    let length = card.name.iter().position(|u| *u == 0).unwrap();
    card.name[..length].reverse();
    // No zero at the end.
    card.code = [65, 66, 67];
    true
}

/// Calls a function with 0, 1, 2 and so on until it gives 0. Returns how often.
#[unsafe(no_mangle)]
pub extern "C" fn each(count: i32, visit: extern "C" fn(i32) -> i32) -> i32 {
    (0..count).find(|i| visit(*i) == 0).map_or(count, |i| i + 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn ask_all(ask: extern "C" fn(i8, u16, f64, bool, *const u8, *mut c_void, Point) -> f64) -> f64 {
    ask(-5, 65535, 0.25, true, c"grüße".as_ptr().cast(), std::ptr::null_mut(), Point { x: 3, y: -4 }) * 2.0
}

#[unsafe(no_mangle)]
pub extern "C" fn small_answers(a: extern "C" fn() -> i8, b: extern "C" fn() -> bool, c: extern "C" fn() -> u16) -> i32 {
    i32::from(a()) + i32::from(b()) * 1000 + i32::from(c())
}

static KEPT: std::sync::Mutex<Option<extern "C" fn(i32) -> i32>> = std::sync::Mutex::new(None);

#[unsafe(no_mangle)]
pub extern "C" fn remember(call: Option<extern "C" fn(i32) -> i32>) {
    *KEPT.lock().unwrap() = call;
}

#[unsafe(no_mangle)]
pub extern "C" fn call_remembered(n: i32) -> i32 {
    let call = *KEPT.lock().unwrap();
    call.map_or(-1, |call| call(n))
}

#[repr(C)]
pub struct Handler {
    factor: i32,
    call: extern "C" fn(i32) -> i32,
    other: Option<extern "C" fn(i32) -> i32>,
}

/// # Safety
/// `handler` is a valid address.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_handler(handler: *const Handler) -> i32 {
    let handler = unsafe { &*handler };
    remember(Some(handler.call));
    handler.factor * i32::from(handler.other.is_none())
}

#[unsafe(no_mangle)]
pub extern "C" fn call_elsewhere(call: extern "C" fn(i32) -> i32) -> i32 {
    std::thread::spawn(move || call(1)).join().unwrap_or(-1)
}

static SIGNALS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());
static SIGNALLED: std::sync::Condvar = std::sync::Condvar::new();

#[unsafe(no_mangle)]
pub extern "C" fn signal(which: i32) {
    SIGNALS.lock().unwrap().push(which);
    SIGNALLED.notify_all();
}

/// Waits for a signal. Gives false if none comes for a long time.
#[unsafe(no_mangle)]
pub extern "C" fn wait_for_signal(which: i32) -> bool {
    let time = std::time::Duration::from_secs(10);
    let (_guard, result) = SIGNALLED.wait_timeout_while(SIGNALS.lock().unwrap(), time, |all| !all.contains(&which)).unwrap();
    !result.timed_out()
}

/// # Safety
/// `compare` only reads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn largest(compare: extern "C" fn(*const Point, *const Point) -> i32) -> Point {
    let all = [Point { x: 1, y: 9 }, Point { x: 7, y: 2 }, Point { x: 3, y: 3 }];
    let mut best = &all[0];
    for p in &all[1..] {
        if compare(p, best) > 0 {
            best = p;
        }
    }
    *best
}
