//! Calendar dates, as the number of days since 1970. The runtime of compiled programs uses this file too.

/// The first and last day that a `Date` can hold: years 1 to 9999.
pub(crate) const DAYS: std::ops::RangeInclusive<i64> = -719_162..=2_932_896;

pub(crate) fn to_days(year: i64, month: i64, day: i64) -> i64 {
    // Counts from March, so that the leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let in_era = year.rem_euclid(400);
    let in_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + in_era * 365 + in_era / 4 - in_era / 100 + in_year - 719_468
}

pub(crate) fn from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let in_era = days.rem_euclid(146_097);
    let year = (in_era - in_era / 1460 + in_era / 36_524 - in_era / 146_096) / 365;
    let in_year = in_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * in_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year + era * 400 + i64::from(month <= 2), month, in_year - (153 * shifted + 2) / 5 + 1)
}

pub(crate) fn show_date(days: i64) -> String {
    let (year, month, day) = from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Reads `2027-01-15`.
pub(crate) fn parse_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts[..] else { return None };
    let well_formed = (year.len(), month.len(), day.len()) == (4, 2, 2);
    if !well_formed || !text.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return None;
    }
    let (year, month, day) = (year.parse().ok()?, month.parse().ok()?, day.parse().ok()?);
    is_real_date(year, month, day).then(|| to_days(year.into(), month.into(), day.into()))
}

/// Today in the computer's own time zone.
pub(crate) fn today() -> i64 {
    local_date().map_or_else(
        || {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            now.map_or(0, |d| d.as_secs() as i64 / 86_400)
        },
        |(year, month, day)| to_days(year, month, day),
    )
}

#[cfg(windows)]
fn local_date() -> Option<(i64, i64, i64)> {
    unsafe extern "system" {
        fn GetLocalTime(time: *mut [u16; 8]);
    }
    let mut time = [0u16; 8];
    // SAFETY: SYSTEMTIME is eight 16-bit numbers, and the call only fills them in.
    unsafe { GetLocalTime(&mut time) };
    Some((time[0].into(), time[1].into(), time[3].into()))
}

#[cfg(all(unix, target_pointer_width = "64"))]
fn local_date() -> Option<(i64, i64, i64)> {
    unsafe extern "C" {
        fn time(out: *mut i64) -> i64;
        fn localtime_r(time: *const i64, out: *mut [i64; 16]) -> *mut [i64; 16];
    }
    // `struct tm` starts with nine 32-bit numbers and takes 56 bytes; this leaves plenty of room.
    let mut parts = [0i64; 16];
    // SAFETY: both pointers are valid for the whole call, and the buffer is larger than `struct tm`.
    let done = unsafe {
        let now = time(std::ptr::null_mut());
        !localtime_r(&now, &mut parts).is_null()
    };
    let field = |i: usize| -> i64 {
        let bytes = parts[i / 2].to_ne_bytes();
        let at = (i % 2) * 4;
        i32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]).into()
    };
    done.then(|| (field(5) + 1900, field(4) + 1, field(3)))
}

#[cfg(not(any(windows, all(unix, target_pointer_width = "64"))))]
fn local_date() -> Option<(i64, i64, i64)> {
    None
}

pub(crate) fn is_real_date(year: u32, month: u32, day: u32) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=9999).contains(&year) && (1..=days).contains(&day)
}
