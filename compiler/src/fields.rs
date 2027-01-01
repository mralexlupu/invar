//! What someone types into a field for a number or date. The runtime of compiled programs uses this file too.

use crate::dates::parse_date;
use crate::decimal::Decimal;

/// What a field holds.
#[derive(Clone, Copy)]
pub(crate) enum Form {
    /// Whole numbers from one to another.
    Whole(i128, i128),
    Float,
    Decimal,
    Date,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Typed {
    Whole(i128),
    Float(f64),
    Decimal(Decimal),
    Date(i64),
}

/// An empty number is zero. `None` if the text is not a value of this form.
pub(crate) fn read_field(form: Form, text: &str) -> Option<Typed> {
    // Input methods also write wide digits and signs.
    let plain = |c: char| match c {
        '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '−' => '-',
        _ => c,
    };
    let text: String = text.trim().chars().map(plain).collect();
    let text = text.as_str();
    let whole = if text.is_empty() { "0" } else { text };
    // Someone who is typing `12.50` first types `12.`.
    let number = match whole.strip_suffix('.') {
        Some(start) if start.ends_with(|c: char| c.is_ascii_digit()) && !start.contains('.') => start,
        _ => whole,
    };
    match form {
        Form::Whole(low, high) => whole.parse().ok().filter(|n| (low..=high).contains(n)).map(Typed::Whole),
        Form::Float => {
            let plain = number.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
            number.parse::<f64>().ok().filter(|n| plain && n.is_finite()).map(Typed::Float)
        }
        Form::Decimal => Decimal::parse(number).map(Typed::Decimal),
        Form::Date => parse_date(text).map(Typed::Date),
    }
}
