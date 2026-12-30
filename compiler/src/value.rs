//! Values of a running program.

use crate::ast::{Body, Name};
use crate::check::{FunctionInfo, Program, TypeKindInfo};
use crate::tasks::{ReceiverEnd, Scope, SenderEnd, Task};
use crate::types::{SIZED, Ty};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

pub(crate) type Slot<'a> = Rc<RefCell<Value<'a>>>;

#[derive(Clone)]
pub(crate) enum Value<'a> {
    Void,
    None,
    Bool(bool),
    Int(i64),
    Sized(&'static str, i128),
    Float(f64),
    /// In cents.
    Money(i128),
    /// Days since 1970-01-01.
    Date(i64),
    Str(Rc<str>),
    Bytes(Rc<[u8]>),
    Char(char),
    List(Rc<Parts<'a>>),
    Map(Rc<Table<'a>>),
    Tuple(Rc<Parts<'a>>),
    Entry(Rc<(Value<'a>, Value<'a>)>),
    Data(usize, Rc<Parts<'a>>),
    Enum(usize, usize, Rc<Parts<'a>>),
    Distinct(usize, Rc<Value<'a>>),
    Entity(Rc<Entity<'a>>),
    Id(usize, u64),
    Func(Rc<Func<'a>>),
    /// Never zero.
    Pointer(usize),
    Scope(Arc<Scope>),
    Task(Rc<Started<'a>>),
    Sender(Arc<SenderEnd>),
    Receiver(Arc<ReceiverEnd>),
}

/// A task, and its result or error if that stayed on this thread.
pub(crate) struct Started<'a> {
    pub task: Arc<Task>,
    pub kept: RefCell<Option<Result<Value<'a>, Value<'a>>>>,
}

/// The values inside another value.
#[derive(Clone, Default, PartialEq, Hash)]
pub(crate) struct Parts<'a>(Vec<Value<'a>>);

impl<'a> std::ops::Deref for Parts<'a> {
    type Target = Vec<Value<'a>>;
    fn deref(&self) -> &Vec<Value<'a>> {
        &self.0
    }
}
impl<'a> std::ops::DerefMut for Parts<'a> {
    fn deref_mut(&mut self) -> &mut Vec<Value<'a>> {
        &mut self.0
    }
}
impl Drop for Parts<'_> {
    /// Takes nested values apart one by one. Doing it by recursion would overflow the stack for a long chain.
    fn drop(&mut self) {
        let mut waiting = std::mem::take(&mut self.0);
        while let Some(value) = waiting.pop() {
            match value {
                Value::List(mut parts) | Value::Tuple(mut parts) | Value::Data(_, mut parts) | Value::Enum(_, _, mut parts) => {
                    if let Some(parts) = Rc::get_mut(&mut parts) {
                        waiting.append(&mut parts.0);
                    }
                }
                Value::Entity(mut entity) => {
                    if let Some(entity) = Rc::get_mut(&mut entity) {
                        waiting.append(&mut entity.fields.get_mut().0);
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'a> From<Vec<Value<'a>>> for Parts<'a> {
    fn from(values: Vec<Value<'a>>) -> Self {
        Parts(values)
    }
}

/// Shares the values inside a `data` value, tuple, list or variant.
pub(crate) fn parts(values: Vec<Value<'_>>) -> Rc<Parts<'_>> {
    Rc::new(Parts(values))
}

/// An entity or a store.
pub(crate) struct Entity<'a> {
    pub ty: usize,
    pub id: u64,
    pub fields: RefCell<Parts<'a>>,
    /// For a store: the contents of each table.
    pub tables: RefCell<Vec<Rc<Parts<'a>>>>,
    /// Kept in a table, or a store itself.
    pub stored: Cell<bool>,
    pub removed: Cell<bool>,
    /// The address of the store whose table holds it, or 0.
    pub owner: Cell<usize>,
}

pub(crate) enum Func<'a> {
    Closure { params: &'a [Name], body: &'a Body, env: Env<'a> },
    /// A declared function, and the value it belongs to.
    Declared(usize, Option<Value<'a>>),
    /// A library function, its group, the value it belongs to and its result type.
    Library(&'static str, &'static crate::ast::Function, Value<'a>, Option<&'a Ty>),
}

/// The names visible at some point in the program.
#[derive(Clone, Default)]
pub(crate) struct Env<'a> {
    pub vars: Vec<(&'a str, Slot<'a>)>,
    pub this: Option<Value<'a>>,
}

/// A map that remembers the order in which keys were added.
#[derive(Clone, Default)]
pub(crate) struct Table<'a> {
    pub entries: Vec<(Value<'a>, Value<'a>)>,
    places: HashMap<Value<'a>, usize>,
}

impl<'a> Table<'a> {
    pub fn get(&self, key: &Value<'a>) -> Option<&Value<'a>> {
        self.places.get(key).map(|&i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, key: &Value<'a>) -> Option<&mut Value<'a>> {
        self.places.get(key).map(|&i| &mut self.entries[i].1)
    }
    pub fn set(&mut self, key: Value<'a>, value: Value<'a>) {
        match self.places.get(&key) {
            Some(&i) => self.entries[i].1 = value,
            None => {
                self.places.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }
    /// Every value it refers to. Keys come twice, because it keeps them in two places.
    pub fn held(&self) -> impl Iterator<Item = &Value<'a>> {
        self.entries.iter().flat_map(|(k, v)| [k, v]).chain(self.places.keys())
    }
    pub fn remove(&mut self, key: &Value<'a>) {
        if let Some(i) = self.places.remove(key) {
            self.entries.remove(i);
            self.places.values_mut().filter(|p| **p > i).for_each(|p| *p -= 1);
        }
    }
}

impl PartialEq for Value<'_> {
    fn eq(&self, other: &Self) -> bool {
        use Value::*;
        match (self, other) {
            (Void, Void) | (None, None) => true,
            (Bool(a), Bool(b)) => a == b,
            (Int(a), Int(b)) => a == b,
            (Sized(_, a), Sized(_, b)) => a == b,
            (Float(a), Float(b)) => a == b,
            (Money(a), Money(b)) => a == b,
            (Date(a), Date(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Char(a), Char(b)) => a == b,
            (List(a), List(b)) | (Tuple(a), Tuple(b)) => a == b,
            (Map(a), Map(b)) => {
                a.entries.len() == b.entries.len() && a.entries.iter().all(|(k, v)| b.get(k) == Some(v))
            }
            (Entry(a), Entry(b)) => a == b,
            (Data(s, a), Data(t, b)) => s == t && a == b,
            (Enum(s, i, a), Enum(t, j, b)) => s == t && i == j && a == b,
            (Distinct(s, a), Distinct(t, b)) => s == t && a == b,
            (Entity(a), Entity(b)) => Rc::ptr_eq(a, b),
            (Id(s, a), Id(t, b)) => s == t && a == b,
            (Func(a), Func(b)) => Rc::ptr_eq(a, b),
            (Pointer(a), Pointer(b)) => a == b,
            (Bytes(a), Bytes(b)) => a == b,
            (Scope(a), Scope(b)) => Arc::ptr_eq(a, b),
            (Task(a), Task(b)) => Rc::ptr_eq(a, b),
            (Sender(a), Sender(b)) => Arc::ptr_eq(a, b),
            (Receiver(a), Receiver(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
// `Float` is not allowed as a key, so every key equals itself.
impl Eq for Value<'_> {}

impl Hash for Value<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        use Value::*;
        match self {
            Void | None | Float(_) | Func(_) | Scope(_) | Task(_) | Sender(_) | Receiver(_) => {}
            Bool(a) => a.hash(state),
            Int(a) | Date(a) => a.hash(state),
            Sized(_, a) | Money(a) => a.hash(state),
            Str(a) => a.hash(state),
            Bytes(a) => a.hash(state),
            Char(a) => a.hash(state),
            List(a) | Tuple(a) | Data(_, a) => a.hash(state),
            // Equal maps may differ in order.
            Map(a) => a.entries.len().hash(state),
            Entry(a) => a.hash(state),
            Enum(_, i, a) => (i, a).hash(state),
            Distinct(_, a) => a.hash(state),
            Entity(a) => (a.ty, a.id).hash(state),
            Id(ty, a) => (ty, a).hash(state),
            Pointer(a) => a.hash(state),
        }
    }
}

impl<'a> Value<'a> {
    pub fn text(text: impl Into<Rc<str>>) -> Self {
        Value::Str(text.into())
    }
    pub fn list(items: Vec<Value<'a>>) -> Self {
        Value::List(parts(items))
    }
    pub fn is_none(&self) -> bool {
        matches!(self, Value::None)
    }
    pub fn is_true(&self) -> bool {
        matches!(self, Value::Bool(true))
    }

    /// The order of two values of the same ordered type.
    pub fn order(&self, other: &Self) -> Option<Ordering> {
        use Value::*;
        match (self, other) {
            (Int(a), Int(b)) | (Date(a), Date(b)) => Some(a.cmp(b)),
            (Sized(_, a), Sized(_, b)) | (Money(a), Money(b)) => Some(a.cmp(b)),
            (Float(a), Float(b)) => a.partial_cmp(b),
            (Str(a), Str(b)) => Some(a.cmp(b)),
            (Char(a), Char(b)) => Some(a.cmp(b)),
            _ => Option::None,
        }
    }

    /// Whether this value has the given type.
    pub fn has_type(&self, ty: &Ty) -> bool {
        match (self, ty) {
            (Value::Void, Ty::Void) | (Value::Bool(_), Ty::Bool) | (Value::Int(_), Ty::Int) => true,
            (Value::Float(_), Ty::Float) | (Value::Money(_), Ty::Money) | (Value::Date(_), Ty::Date) => true,
            (Value::Str(_), Ty::Str) | (Value::Char(_), Ty::Char) | (Value::Pointer(_), Ty::Pointer) | (Value::Bytes(_), Ty::Bytes) => true,
            (Value::Sized(a, _), Ty::Sized(b)) => a == b,
            (Value::None, Ty::Optional(_)) => true,
            (value, Ty::Optional(inner)) => value.has_type(inner),
            (Value::List(items), Ty::List(ty)) => items.iter().all(|v| v.has_type(ty)),
            (Value::Map(map), Ty::Map(k, v)) => map.entries.iter().all(|(a, b)| a.has_type(k) && b.has_type(v)),
            (Value::Tuple(items), Ty::Tuple(types)) => {
                items.len() == types.len() && items.iter().zip(types).all(|(v, t)| v.has_type(t))
            }
            (Value::Data(id, _) | Value::Enum(id, ..) | Value::Distinct(id, _), Ty::Named(ty)) => id == ty,
            (Value::Entity(entity), Ty::Named(ty)) => entity.ty == *ty,
            (Value::Id(id, _), Ty::Id(ty)) => id == ty,
            _ => false,
        }
    }

    /// What `Type name` starts with when no value is given.
    pub fn default_of(ty: &Ty) -> Option<Self> {
        Some(match ty {
            Ty::Int => Value::Int(0),
            Ty::Sized(name) => Value::Sized(name, 0),
            Ty::Float => Value::Float(0.0),
            Ty::Money => Value::Money(0),
            Ty::Bool => Value::Bool(false),
            Ty::Str => Value::text(""),
            Ty::List(_) => Value::list(Vec::new()),
            Ty::Map(..) => Value::Map(Rc::default()),
            Ty::Optional(_) | Ty::None => Value::None,
            _ => return Option::None,
        })
    }
}

/// Writes a value as text. `quoted` puts quotes around strings, as inside a list.
pub(crate) fn show(program: &Program, value: &Value, quoted: bool) -> String {
    let all = |items: &[Value]| items.iter().map(|v| show(program, v, true)).collect::<Vec<_>>().join(", ");
    match value {
        Value::Void => "nothing".into(),
        Value::None => "none".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Sized(_, n) => n.to_string(),
        Value::Float(n) => format!("{n:?}"),
        Value::Money(cents) => show_money(*cents),
        Value::Date(days) => show_date(*days),
        Value::Str(text) if quoted => format!("{text:?}"),
        Value::Str(text) => text.to_string(),
        Value::Char(c) if quoted => format!("{c:?}"),
        Value::Char(c) => c.to_string(),
        Value::Bytes(bytes) => hex(bytes),
        Value::Scope(_) => "a scope".into(),
        Value::Task(_) => "a task".into(),
        Value::Sender(_) => "a sender".into(),
        Value::Receiver(_) => "a receiver".into(),
        Value::Pointer(address) => format!("Pointer({address:#x})"),
        Value::List(items) => format!("[{}]", all(items)),
        Value::Map(map) if map.entries.is_empty() => "[:]".into(),
        Value::Map(map) => {
            let entry = |(k, v): &(Value, Value)| format!("{}: {}", show(program, k, true), show(program, v, true));
            format!("[{}]", map.entries.iter().map(entry).collect::<Vec<_>>().join(", "))
        }
        Value::Tuple(items) => format!("({})", all(items)),
        Value::Entry(entry) => format!("{}: {}", show(program, &entry.0, true), show(program, &entry.1, true)),
        Value::Data(id, fields) => {
            let info = &program.types[*id];
            let TypeKindInfo::Data(names) = &info.kind else { return info.name.clone() };
            if names.is_empty() {
                return info.name.clone();
            }
            let field = |(n, v): (&crate::check::ParamInfo, &Value)| format!("{}: {}", n.name, show(program, v, true));
            format!("{}({})", info.name, names.iter().zip(fields.iter()).map(field).collect::<Vec<_>>().join(", "))
        }
        Value::Enum(id, variant, fields) => {
            let name = match &program.types[*id].kind {
                TypeKindInfo::Enum(all) => all[*variant].0.as_str(),
                _ => "?",
            };
            if fields.is_empty() { name.into() } else { format!("{name}({})", all(fields)) }
        }
        Value::Distinct(_, inner) => show(program, inner, quoted),
        Value::Entity(entity) => format!("{} {}", program.types[entity.ty].name, entity.id),
        Value::Id(_, id) => id.to_string(),
        Value::Func(func) => match &**func {
            Func::Declared(id, _) => {
                let info: &FunctionInfo = &program.functions[*id];
                format!("function {}", info.decl.name.text)
            }
            _ => "function".into(),
        },
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn show_money(cents: i128) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}{}.{:02}", cents / 100, cents % 100)
}

/// Reads `12`, `12.5` or `-12.50`.
pub(crate) fn parse_money(text: &str) -> Option<i128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let is_number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !is_number(whole) || !is_number(part) || part.len() > 2 {
        return None;
    }
    let part: i128 = format!("{part:0<2}").parse().ok()?;
    let cents = whole.parse::<i128>().ok()?.checked_mul(100)?.checked_add(part)?;
    Some(if negative { -cents } else { cents })
}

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
    crate::check::is_real_date(year, month, day).then(|| to_days(year.into(), month.into(), day.into()))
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

pub(crate) fn sized_range(name: &str) -> (i128, i128) {
    SIZED.iter().find(|(n, ..)| *n == name).map_or((0, 0), |&(_, low, high)| (low, high))
}
