//! `Decimal` and `Date` in compiled programs.

use super::dates::{DAYS, from_days, is_real_date, parse_date, show_date, to_days, today};
use super::decimal::Decimal;
use super::{Text, make, read};

/// A `Decimal` as compiled code knows it: the two halves of its digits, and its decimals.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Exact {
    low: u64,
    high: u64,
    decimals: u64,
}

impl From<Decimal> for Exact {
    fn from(n: Decimal) -> Self {
        let (digits, decimals) = n.parts();
        Exact { low: digits as u64, high: (digits >> 64) as u64, decimals: decimals.into() }
    }
}
impl From<Exact> for Decimal {
    fn from(n: Exact) -> Self {
        Decimal::new((i128::from(n.high as i64) << 64) | i128::from(n.low), n.decimals as u32).unwrap_or_default()
    }
}

/// Puts a result in `out`, if there is one.
pub(super) unsafe fn give<T>(result: Option<T>, out: *mut T) -> bool {
    match result {
        Some(value) => {
            unsafe { out.write(value) };
            true
        }
        None => false,
    }
}
unsafe fn two(a: *const Exact, b: *const Exact) -> (Decimal, Decimal) {
    unsafe { ((*a).into(), (*b).into()) }
}

// These say whether the exact result fits. Counts of decimals are from 0 to 28.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_add(a: *const Exact, b: *const Exact, out: *mut Exact) -> bool {
    unsafe {
        let (a, b) = two(a, b);
        give(a.add(b).map(Exact::from), out)
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_subtract(a: *const Exact, b: *const Exact, out: *mut Exact) -> bool {
    unsafe {
        let (a, b) = two(a, b);
        give(a.subtract(b).map(Exact::from), out)
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_multiply(a: *const Exact, b: *const Exact, out: *mut Exact) -> bool {
    unsafe {
        let (a, b) = two(a, b);
        give(a.multiply(b).map(Exact::from), out)
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_negate(a: *const Exact, out: *mut Exact) -> bool {
    unsafe { give(Decimal::from(*a).negate().map(Exact::from), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_round(a: *const Exact, decimals: i64, out: *mut Exact) -> bool {
    unsafe { give(Decimal::from(*a).round(decimals as u32).map(Exact::from), out) }
}
/// `b` is not zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_divide(a: *const Exact, b: *const Exact, decimals: i64, out: *mut Exact) -> bool {
    unsafe {
        let (a, b) = two(a, b);
        give(a.divide(b, decimals as u32).map(Exact::from), out)
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_percent(a: *const Exact, percent: i64, out: *mut Exact) -> bool {
    unsafe { give(Decimal::new(percent.into(), 2).and_then(|part| Decimal::from(*a).multiply(part)).map(Exact::from), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_to_text(a: *const Exact, decimals: i64, out: *mut *mut Text) -> bool {
    unsafe { give(Decimal::from(*a).to_text(decimals as u32).map(|text| make(&[&text])), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_decimal_parse(text: *const Text, out: *mut Exact) -> bool {
    unsafe { give(Decimal::parse(read(text)).map(Exact::from), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_show_decimal(a: *const Exact) -> *mut Text {
    make(&[&Decimal::from(unsafe { *a }).to_string()])
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_compare_decimal(a: *const Exact, b: *const Exact) -> i32 {
    let (a, b) = unsafe { two(a, b) };
    a.cmp(&b) as i32
}

// ---------------------------------------------------------------- Dates

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_make_date(year: i64, month: i64, day: i64, out: *mut i64) -> bool {
    let small = |n: i64| u32::try_from(n).unwrap_or(0);
    let is_real = (1..=9999).contains(&year) && is_real_date(small(year), small(month), small(day));
    unsafe { give(is_real.then(|| to_days(year, month, day)), out) }
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_today() -> i64 {
    today()
}
/// The year, month or day, for a `part` of 0 to 2.
#[unsafe(no_mangle)]
pub extern "C" fn invar_date_part(days: i64, part: i32) -> i64 {
    let (year, month, day) = from_days(days);
    [year, month, day][part as usize]
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_plus_days(days: i64, more: i64, out: *mut i64) -> bool {
    unsafe { give(days.checked_add(more).filter(|d| DAYS.contains(d)), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_date_parse(text: *const Text, out: *mut i64) -> bool {
    unsafe { give(parse_date(read(text)), out) }
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_show_date(days: i64) -> *mut Text {
    make(&[&show_date(days)])
}
