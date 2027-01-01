//! `json.encode` and `json.decode` in compiled programs. For each type, the compiler writes a function that writes its values
//! and one that reads them, out of the parts in this file.

use super::collections::{List, Map, invar_list_push, invar_make_list, invar_make_map, invar_map_set};
use super::dates::{parse_date, show_date};
use super::decimal::Decimal;
use super::json_text::{Json, describe, parse, quote};
use super::numbers::Exact;
use super::{Kind, Object, Text, invar_drop_object, make, read};
use std::ptr::null_mut;

/// Writes the value at an address. Says whether that worked.
type Write = unsafe extern "C" fn(*const u8, &mut String) -> bool;
/// Puts a value at an address, or returns what is wrong with the JSON.
type Read = unsafe extern "C" fn(&Json, *mut u8) -> *mut Text;

// ---------------------------------------------------------------- Writing

#[unsafe(no_mangle)]
pub extern "C" fn invar_json_start() -> *mut String {
    Box::into_raw(Box::default())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_finish(out: *mut String) -> *mut Text {
    make(&[&unsafe { Box::from_raw(out) }])
}
/// Adds text as it is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_add(out: &mut String, text: *const Text) {
    out.push_str(unsafe { read(text) });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_quote(out: &mut String, text: *const Text) {
    out.push_str(&quote(unsafe { read(text) }));
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_float(out: &mut String, n: f64) -> bool {
    if n.is_finite() {
        out.push_str(&format!("{n:?}"));
    }
    n.is_finite()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_decimal(out: &mut String, n: *const Exact) {
    out.push_str(&quote(&Decimal::from(unsafe { *n }).to_string()));
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_date(out: &mut String, days: i64) {
    out.push_str(&quote(&show_date(days)));
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_char(out: &mut String, c: u32) {
    out.push_str(&quote(&char::from_u32(c).unwrap_or_default().to_string()));
}

/// Writes things with commas between them.
fn each(out: &mut String, ends: [char; 2], count: usize, mut write: impl FnMut(&mut String, usize) -> bool) -> bool {
    out.push(ends[0]);
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        if !write(out, i) {
            return false;
        }
    }
    out.push(ends[1]);
    true
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_list(out: &mut String, list: *const List, write: Write) -> bool {
    unsafe { each(out, ['[', ']'], (*list).length(), |out, i| write((*list).element(i), out)) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_set(out: &mut String, set: *const Map, write: Write) -> bool {
    unsafe { each(out, ['[', ']'], (*set).length(), |out, i| write((*set).key(i), out)) }
}
/// With text as keys, a map is an object, and otherwise a list of pairs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_map(out: &mut String, map: *const Map, write_key: Write, write: Write, has_names: bool) -> bool {
    unsafe {
        let pair = |out: &mut String, i| write_key((*map).key(i), out) && { out.push(if has_names { ':' } else { ',' }); write((*map).value(i), out) };
        if has_names || (*map).length() == 0 {
            return each(out, ['{', '}'], (*map).length(), pair);
        }
        each(out, ['[', ']'], (*map).length(), |out, i| {
            out.push('[');
            let done = pair(out, i);
            out.push(']');
            done
        })
    }
}

// ---------------------------------------------------------------- Reading

fn problem(text: &str) -> *mut Text {
    make(&[text])
}
fn wrong(json: &Json, what: &str) -> *mut Text {
    problem(&format!("expected {what}, found {}", describe(json)))
}
/// Puts a value in its place, or explains what is wrong.
unsafe fn give<T>(result: Result<T, String>, out: *mut T) -> *mut Text {
    match result {
        Ok(value) => {
            unsafe { out.write(value) };
            null_mut()
        }
        Err(why) => problem(&why),
    }
}

/// The JSON in a text. If it is not valid, the result is null and `out` gets the reason.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_parse(text: *const Text, out: *mut *mut Text) -> *mut Json {
    match parse(unsafe { read(text) }) {
        Ok(json) => Box::into_raw(Box::new(json)),
        Err(why) => {
            unsafe { *out = problem(&why) };
            null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_free(json: *mut Json) {
    drop(unsafe { Box::from_raw(json) });
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_is_null(json: &Json) -> bool {
    matches!(json, Json::Null)
}
/// `name` is empty for `Int`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_whole(json: &Json, low: i64, high: u64, name: *const Text, out: *mut i64) -> *mut Text {
    let (Json::Number(text), name) = (json, unsafe { read(name) }) else { return wrong(json, "a number") };
    let number = text.parse::<i128>().ok().filter(|n| (i128::from(low)..=i128::from(high)).contains(n));
    let why = || if name.is_empty() { format!("`{text}` is not an `Int`") } else { format!("`{text}` does not fit in `{name}`") };
    unsafe { give(number.map(|n| n as i64).ok_or_else(why), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_float(json: &Json, out: *mut f64) -> *mut Text {
    let Json::Number(text) = json else { return wrong(json, "a number") };
    unsafe { give(text.parse().map_err(|_| format!("`{text}` is not a number")), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_bool(json: &Json, out: *mut bool) -> *mut Text {
    let Json::Bool(b) = json else { return wrong(json, "true or false") };
    unsafe { give(Ok(*b), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_decimal(json: &Json, out: *mut Exact) -> *mut Text {
    let (Json::Number(text) | Json::Text(text)) = json else { return wrong(json, "text") };
    unsafe { give(Decimal::parse(text).map(Exact::from).ok_or_else(|| format!("`{text}` is not a `Decimal`")), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_date(json: &Json, out: *mut i64) -> *mut Text {
    let Json::Text(text) = json else { return wrong(json, "text") };
    unsafe { give(parse_date(text).ok_or_else(|| format!("`{text}` is not a date such as 2027-01-15")), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_text(json: &Json, out: *mut *mut Text) -> *mut Text {
    let Json::Text(text) = json else { return wrong(json, "text") };
    unsafe { give(Ok(make(&[text])), out) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_char(json: &Json, out: *mut u32) -> *mut Text {
    match json {
        Json::Text(text) if text.chars().count() == 1 => unsafe { give(Ok(text.chars().next().unwrap_or(' ') as u32), out) },
        _ => wrong(json, "text"),
    }
}

/// Room for one element while it is read, large and aligned enough for any.
type Room = [u128; 8];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_list(json: &Json, kind: &'static Kind, item: Read, out: *mut *mut List) -> *mut Text {
    let Json::List(items) = json else { return wrong(json, "a list") };
    unsafe {
        let list = invar_make_list(kind, items.len());
        for json in items {
            let mut room: Room = [0; 8];
            let why = item(json, room.as_mut_ptr().cast());
            if !why.is_null() {
                invar_drop_object(list.cast::<Object>());
                return why;
            }
            invar_list_push(list, room.as_ptr().cast());
        }
        *out = list;
    }
    null_mut()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_set(json: &Json, kind: &'static Kind, item: Read, out: *mut *mut Map) -> *mut Text {
    let Json::List(items) = json else { return wrong(json, "a list") };
    unsafe {
        let set = invar_make_map(kind);
        for json in items {
            let mut room: Room = [0; 8];
            let why = item(json, room.as_mut_ptr().cast());
            if !why.is_null() {
                invar_drop_object(set.cast::<Object>());
                return why;
            }
            invar_map_set(set, room.as_ptr().cast(), null_mut());
        }
        *out = set;
    }
    null_mut()
}
/// `has_names` says that the keys are text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_map(json: &Json, kind: &'static Kind, read_key: Read, read_value: Read, has_names: bool, out: *mut *mut Map) -> *mut Text {
    unsafe {
        let map = invar_make_map(kind);
        let add = |key: &Json, value: &Json| {
            let (mut first, mut second): (Room, Room) = ([0; 8], [0; 8]);
            let why = read_key(key, first.as_mut_ptr().cast());
            if !why.is_null() {
                return why;
            }
            let why = read_value(value, second.as_mut_ptr().cast());
            if why.is_null() {
                invar_map_set(map, first.as_ptr().cast(), second.as_ptr().cast());
            } else {
                (*map).drop_key(first.as_ptr().cast());
            }
            why
        };
        let why = match json {
            Json::Object(entries) if has_names || entries.is_empty() => {
                entries.iter().map(|(name, value)| add(&Json::Text(name.clone()), value)).find(|why| !why.is_null())
            }
            Json::List(items) => items
                .iter()
                .map(|item| match item {
                    Json::List(pair) if pair.len() == 2 => add(&pair[0], &pair[1]),
                    _ => problem("expected a key and a value"),
                })
                .find(|why| !why.is_null()),
            _ => Some(wrong(json, "an object")),
        };
        if let Some(why) = why {
            invar_drop_object(map.cast::<Object>());
            return why;
        }
        *out = map;
    }
    null_mut()
}

/// Part `i` of a list with `count` parts, or null if it is something else.
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_part(json: &Json, i: usize, count: usize) -> Option<&Json> {
    if let Json::List(items) = json && items.len() == count { items.get(i) } else { None }
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_is_object(json: &Json) -> bool {
    matches!(json, Json::Object(_))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_field<'j>(json: &'j Json, name: *const Text) -> Option<&'j Json> {
    let (Json::Object(entries), name) = (json, unsafe { read(name) }) else { return None };
    entries.iter().find(|(n, _)| n == name).map(|(_, json)| json)
}
/// Says that something else than `what` is there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_wrong(json: &Json, what: *const Text) -> *mut Text {
    wrong(json, unsafe { read(what) })
}
/// Says in which field something is wrong. Takes the reason over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_inside(name: *const Text, why: *mut Text) -> *mut Text {
    unsafe {
        let text = make(&["in `", read(name), "`: ", read(why)]);
        super::invar_drop(why);
        text
    }
}
/// The number of a variant, or -1 if it is something else. `names` are those of `count` variants, and `plain` says of each
/// whether it has no fields. `inside` gets the JSON of the fields, and `why` what is wrong.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_variant(json: &Json, title: *const Text, names: *const *const Text, plain: *const bool, count: usize, inside: *mut *const Json, why: *mut *mut Text) -> i64 {
    unsafe {
        let title = read(title);
        let (name, fields) = match json {
            Json::Text(name) => (name, None),
            Json::Object(entries) => match entries.as_slice() {
                [(name, fields @ Json::Object(_))] => (name, Some(fields)),
                _ => {
                    *why = wrong(json, &format!("a `{title}`"));
                    return -1;
                }
            },
            _ => {
                *why = wrong(json, &format!("a `{title}`"));
                return -1;
            }
        };
        let found = (0..count).find(|i| read(*names.add(*i)) == name && (fields.is_some() || *plain.add(*i)));
        let Some(i) = found else {
            *why = problem(&format!("`{title}` has no variant `{name}`"));
            return -1;
        };
        *inside = fields.unwrap_or(json);
        i as i64
    }
}
