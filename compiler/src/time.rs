//! Lengths of time and moments, as text and back. Both are counted in microseconds.

use crate::value::{from_days, show_date, to_days};

pub(crate) const SECOND: i64 = 1_000_000;
const DAY: i64 = 86_400 * SECOND;

/// The functions that make a `Duration`, and how long one of each is.
pub(crate) const UNITS: &[(&str, i64)] =
    &[("millis", SECOND / 1000), ("seconds", SECOND), ("minutes", 60 * SECOND), ("hours", 3600 * SECOND), ("days", DAY)];

/// Moments with a year of four digits, so that all can be written.
pub(crate) fn is_moment(micros: i64) -> bool {
    (0..=9999).contains(&from_days(micros.div_euclid(DAY)).0)
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64)
}

/// Seconds with as many decimals as needed.
fn seconds(micros: u64) -> String {
    let (whole, rest) = (micros / SECOND as u64, micros % SECOND as u64);
    if rest == 0 { whole.to_string() } else { format!("{whole}.{rest:06}").trim_end_matches('0').into() }
}

/// `1 h 30 min 2.5 s`
pub(crate) fn show_duration(micros: i64) -> String {
    let all = micros.unsigned_abs();
    let (hours, minutes, rest) = (all / (3600 * SECOND as u64), all / (60 * SECOND as u64) % 60, all % (60 * SECOND as u64));
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours} h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes} min"));
    }
    if rest > 0 || parts.is_empty() {
        parts.push(format!("{} s", seconds(rest)));
    }
    format!("{}{}", if micros < 0 { "-" } else { "" }, parts.join(" "))
}

/// `PT5402.5S`, as in ISO 8601.
pub(crate) fn write_duration(micros: i64) -> String {
    format!("{}PT{}S", if micros < 0 { "-" } else { "" }, seconds(micros.unsigned_abs()))
}

/// Reads `PT1H30M2.5S`, where each part can be missing.
pub(crate) fn read_duration(text: &str) -> Option<i64> {
    let (sign, text) = text.strip_prefix('-').map_or((1, text), |t| (-1, t));
    let mut rest = text.strip_prefix("PT").filter(|t| !t.is_empty())?;
    let mut total: i128 = 0;
    for (letter, size) in [('H', 3600 * SECOND), ('M', 60 * SECOND), ('S', SECOND)] {
        if let Some((number, after)) = rest.split_once(letter) {
            total += if letter == 'S' { read_seconds(number)? } else { i128::from(digits(number)?) * i128::from(size) };
            rest = after;
        }
    }
    if !rest.is_empty() { None } else { i64::try_from(total * sign).ok() }
}

fn digits(text: &str) -> Option<i64> {
    if text.bytes().all(|b| b.is_ascii_digit()) { text.parse().ok() } else { None }
}

/// Reads seconds with at most six decimals, as microseconds.
fn read_seconds(text: &str) -> Option<i128> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    if part.is_empty() || part.len() > 6 {
        return None;
    }
    Some(i128::from(digits(whole)?) * i128::from(SECOND) + i128::from(digits(&format!("{part:0<6}"))?))
}

/// `2027-01-15T09:30:00Z`
pub(crate) fn show_instant(micros: i64) -> String {
    let (days, rest) = (micros.div_euclid(DAY), micros.rem_euclid(DAY));
    let (hours, minutes, left) = (rest / (3600 * SECOND), rest / (60 * SECOND) % 60, rest % (60 * SECOND));
    let seconds = seconds(left as u64);
    let pad = if left < 10 * SECOND { "0" } else { "" };
    format!("{}T{hours:02}:{minutes:02}:{pad}{seconds}Z", show_date(days))
}

pub(crate) fn read_instant(text: &str) -> Option<i64> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let [hours, minutes, seconds] = time.split(':').collect::<Vec<_>>()[..] else { return None };
    let days = crate::value::parse_date(date)?;
    if (hours.len(), minutes.len(), seconds.split('.').next()?.len()) != (2, 2, 2) {
        return None;
    }
    let (hours, minutes, left) = (digits(hours)?, digits(minutes)?, read_seconds(seconds)? as i64);
    (hours < 24 && minutes < 60 && left < 60 * SECOND).then(|| days * DAY + hours * 3600 * SECOND + minutes * 60 * SECOND + left)
}

/// A moment that tests start from.
pub(crate) fn near() -> i64 {
    to_days(2000, 1, 1) * DAY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_written_and_read() {
        for (micros, shown, written) in [
            (0, "0 s", "PT0S"),
            (1_500_000, "1.5 s", "PT1.5S"),
            (-90 * SECOND, "-1 min 30 s", "-PT90S"),
            (3600 * SECOND, "1 h", "PT3600S"),
            (i64::MIN, "-2562047788 h 54.775808 s", "-PT9223372036854.775808S"),
            (1, "0.000001 s", "PT0.000001S"),
        ] {
            assert_eq!((show_duration(micros).as_str(), write_duration(micros).as_str()), (shown, written));
            assert_eq!(read_duration(written), Some(micros));
        }
        assert_eq!(read_duration("PT1H30M2.5S"), Some(5_402_500_000));
        for wrong in ["", "PT", "PT5", "P1D", "PT1S2M", "PT1.S", "PT.5S", "PT1.1234567S", "PT+1S", "PTS", "PT99999999999999999999S"] {
            assert_eq!(read_duration(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn moments_are_written_and_read() {
        for (micros, text) in [(0, "1970-01-01T00:00:00Z"), (-1, "1969-12-31T23:59:59.999999Z"), (1_800_005_405_250_000, "2027-01-15T09:30:05.25Z")] {
            assert_eq!(show_instant(micros), text);
            assert_eq!(read_instant(text), Some(micros));
        }
        for wrong in ["2027-01-15", "2027-01-15T09:30Z", "2027-01-15T24:00:00Z", "2027-02-30T00:00:00Z", "2027-01-15T09:30:60Z", "2027-01-15T9:30:00Z", "2027-01-15T09:30:00"] {
            assert_eq!(read_instant(wrong), None, "{wrong}");
        }
        assert!(is_moment(near()) && !is_moment(i64::MAX) && !is_moment(i64::MIN));
    }
}
