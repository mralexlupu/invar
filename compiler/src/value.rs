//! Values of a running program.

use crate::ast::{Body, Name};
use crate::check::{Captures, FunctionInfo, Program, TypeKindInfo};
pub(crate) use crate::dates::{DAYS, from_days, parse_date, show_date, to_days, today};
use crate::decimal::Decimal;
use crate::tasks::{Lock, ReceiverEnd, Scope, SenderEnd, Task};
use crate::types::{SIZED, Ty};
use crate::watch::Watched;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;

pub(crate) type Slot<'a> = Rc<Watched<Value<'a>>>;

#[derive(Clone)]
pub(crate) enum Value<'a> {
    Void,
    None,
    Bool(bool),
    Int(i64),
    Sized(&'static str, i128),
    Float(f64),
    Decimal(Decimal),
    /// Days since 1970-01-01.
    Date(i64),
    Str(Rc<str>),
    Bytes(Rc<[u8]>),
    Char(char),
    List(Rc<Parts<'a>>),
    Range(Rc<Range>),
    Map(Rc<Table<'a>>),
    /// The elements are the keys, and every value is `Void`.
    Set(Rc<Table<'a>>),
    Buffer(Rc<Buffer<'a>>),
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
    Scope(Arc<Scope<'a>>),
    Task(Rc<Started<'a>>),
    Sender(Arc<SenderEnd<'a>>),
    Receiver(Arc<ReceiverEnd<'a>>),
    Mutex(Arc<Lock<'a>>),
    Atomic(Arc<AtomicI64>),
    File(Rc<crate::files::OpenFile>),
}

/// The numbers `first`, `first + step` and so on. The wide type holds every range of `Int` and its count.
#[derive(PartialEq)]
pub(crate) struct Range {
    pub first: i128,
    pub count: i128,
    /// Negative when counting down.
    pub step: i128,
}

impl Range {
    /// From `start` up to but not including `end`.
    pub fn new(start: i128, end: i128) -> Self {
        Range { first: start, count: (end - start).max(0), step: 1 }
    }
    pub fn at(&self, i: i128) -> i64 {
        // Every number of a range lies between two `Int`s.
        (self.first + i * self.step) as i64
    }
    pub fn every(&self, by: i64) -> Self {
        let by = i128::from(by);
        let count = (self.count + by - 1) / by;
        // With one number or none, the distance means nothing and could grow without end.
        Range { first: self.first, count, step: if count > 1 { self.step * by } else { 1 } }
    }
    pub fn reverse(&self) -> Self {
        Range { first: self.first + (self.count - 1).max(0) * self.step, count: self.count, step: -self.step }
    }
}

/// What a loop goes over.
pub(crate) enum Items<'a> {
    List(Rc<Parts<'a>>),
    Range(Rc<Range>),
}

impl<'a> Items<'a> {
    pub fn get(&self, i: usize) -> Option<Value<'a>> {
        match self {
            Items::List(list) => list.get(i).cloned(),
            Items::Range(range) => ((i as i128) < range.count).then(|| Value::Int(range.at(i as i128))),
        }
    }
}

/// A list that changes in place. It shares its elements with a frozen list until one of them changes.
pub(crate) struct Buffer<'a> {
    pub items: Watched<Rc<Parts<'a>>>,
}

/// A task, and its result or error if that stayed on this thread.
pub(crate) struct Started<'a> {
    pub task: Arc<Task<'a>>,
    pub kept: Watched<Option<Result<Value<'a>, Value<'a>>>>,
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
                // Weak references do not matter here.
                Value::List(parts) | Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) => {
                    if let Some(mut parts) = Rc::into_inner(parts) {
                        waiting.append(&mut parts.0);
                    }
                }
                Value::Entity(entity) => {
                    if let Some(mut entity) = Rc::into_inner(entity) {
                        waiting.append(&mut entity.fields.get_mut().0);
                    }
                }
                Value::Buffer(buffer) => waiting.extend(Rc::into_inner(buffer).map(|b| Value::List(b.items.into_inner()))),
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
    pub fields: Watched<Parts<'a>>,
    /// For a store: the contents of each table.
    pub tables: Watched<Vec<Rc<Parts<'a>>>>,
    /// Kept in a table, or a store itself.
    pub stored: Cell<bool>,
    pub removed: Cell<bool>,
    /// The address of the store whose table holds it, or 0.
    pub owner: Cell<usize>,
}

impl Entity<'_> {
    /// Removed, or garbage that some list of all entities still knows for a moment.
    pub fn is_gone(&self) -> bool {
        self.removed.get() || self.fields.is_condemned()
    }
}

pub(crate) enum Func<'a> {
    /// `used` is what it uses from around it.
    Closure { params: &'a [Name], body: &'a Body, used: Option<&'a Captures>, env: Env<'a> },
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
    /// Keeps only the entries whose key passes the test.
    pub fn retain(&mut self, mut test: impl FnMut(&Value<'a>) -> bool) {
        self.entries.retain(|(key, _)| test(key));
        self.places = self.entries.iter().enumerate().map(|(i, (key, _))| (key.clone(), i)).collect();
    }
    pub fn keys(&self) -> impl Iterator<Item = &Value<'a>> {
        self.entries.iter().map(|(key, _)| key)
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
            (Decimal(a), Decimal(b)) => a == b,
            (Date(a), Date(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Char(a), Char(b)) => a == b,
            (List(a), List(b)) | (Tuple(a), Tuple(b)) => a == b,
            (Map(a), Map(b)) | (Set(a), Set(b)) => {
                a.entries.len() == b.entries.len() && a.entries.iter().all(|(k, v)| b.get(k) == Some(v))
            }
            (Range(a), Range(b)) => a == b,
            (Entry(a), Entry(b)) => a == b,
            (Data(s, a), Data(t, b)) => s == t && a == b,
            (Enum(s, i, a), Enum(t, j, b)) => s == t && i == j && a == b,
            (Distinct(s, a), Distinct(t, b)) => s == t && a == b,
            (Entity(a), Entity(b)) => Rc::ptr_eq(a, b),
            (Buffer(a), Buffer(b)) => Rc::ptr_eq(a, b),
            (File(a), File(b)) => Rc::ptr_eq(a, b),
            (Id(s, a), Id(t, b)) => s == t && a == b,
            (Func(a), Func(b)) => Rc::ptr_eq(a, b),
            (Pointer(a), Pointer(b)) => a == b,
            (Bytes(a), Bytes(b)) => a == b,
            (Scope(a), Scope(b)) => Arc::ptr_eq(a, b),
            (Task(a), Task(b)) => Rc::ptr_eq(a, b),
            (Sender(a), Sender(b)) => Arc::ptr_eq(a, b),
            (Receiver(a), Receiver(b)) => Arc::ptr_eq(a, b),
            (Mutex(a), Mutex(b)) => Arc::ptr_eq(a, b),
            (Atomic(a), Atomic(b)) => Arc::ptr_eq(a, b),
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
            Void | None | Float(_) | Range(_) | Buffer(_) | File(_) | Func(_) | Scope(_) | Task(_) | Sender(_) | Receiver(_) | Mutex(_) | Atomic(_) => {}
            Bool(a) => a.hash(state),
            Int(a) | Date(a) => a.hash(state),
            Sized(_, a) => a.hash(state),
            Decimal(a) => a.hash(state),
            Str(a) => a.hash(state),
            Bytes(a) => a.hash(state),
            Char(a) => a.hash(state),
            List(a) | Tuple(a) | Data(_, a) => a.hash(state),
            // Equal maps and sets may differ in order.
            Map(a) | Set(a) => a.entries.len().hash(state),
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
    /// Elements that are there already keep their first place.
    pub fn set(items: impl IntoIterator<Item = Value<'a>>) -> Self {
        let mut table = Table::default();
        items.into_iter().for_each(|item| table.set(item, Value::Void));
        Value::Set(Rc::new(table))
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
            (Sized(_, a), Sized(_, b)) => Some(a.cmp(b)),
            (Decimal(a), Decimal(b)) => Some(a.cmp(b)),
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
            (Value::Float(_), Ty::Float) | (Value::Decimal(_), Ty::Decimal) | (Value::Date(_), Ty::Date) => true,
            (Value::Str(_), Ty::Str) | (Value::Char(_), Ty::Char) | (Value::Pointer(_), Ty::Pointer) | (Value::Bytes(_), Ty::Bytes) => true,
            (Value::Sized(a, _), Ty::Sized(b)) => a == b,
            (Value::None, Ty::Optional(_)) => true,
            (value, Ty::Optional(inner)) => value.has_type(inner),
            (Value::List(items), Ty::List(ty)) => items.iter().all(|v| v.has_type(ty)),
            (Value::Map(map), Ty::Map(k, v)) => map.entries.iter().all(|(a, b)| a.has_type(k) && b.has_type(v)),
            (Value::Set(items), Ty::Set(ty)) => items.keys().all(|v| v.has_type(ty)),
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
            Ty::Decimal => Value::Decimal(Decimal::default()),
            Ty::Bool => Value::Bool(false),
            Ty::Str => Value::text(""),
            Ty::List(_) => Value::list(Vec::new()),
            Ty::Map(..) => Value::Map(Rc::default()),
            Ty::Set(_) => Value::Set(Rc::default()),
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
        Value::Decimal(n) => n.to_string(),
        Value::Date(days) => show_date(*days),
        Value::Str(text) if quoted => format!("{text:?}"),
        Value::Str(text) => text.to_string(),
        Value::Char(c) if quoted => format!("{c:?}"),
        Value::Char(c) => c.to_string(),
        Value::Bytes(bytes) => hex(bytes),
        Value::Range(_) => "a range".into(),
        Value::Scope(_) => "a scope".into(),
        Value::Task(_) => "a task".into(),
        Value::Sender(_) => "a sender".into(),
        Value::Receiver(_) => "a receiver".into(),
        Value::Mutex(_) => "a mutex".into(),
        Value::Buffer(_) => "a buffer".into(),
        Value::File(_) => "a file".into(),
        Value::Atomic(_) => "an atomic".into(),
        Value::Pointer(address) => format!("Pointer({address:#x})"),
        Value::List(items) => format!("[{}]", all(items)),
        Value::Map(map) if map.entries.is_empty() => "[:]".into(),
        Value::Map(map) => {
            let entry = |(k, v): &(Value, Value)| format!("{}: {}", show(program, k, true), show(program, v, true));
            format!("[{}]", map.entries.iter().map(entry).collect::<Vec<_>>().join(", "))
        }
        Value::Set(items) => format!("[{}]", items.keys().map(|v| show(program, v, true)).collect::<Vec<_>>().join(", ")),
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

pub(crate) fn sized_range(name: &str) -> (i128, i128) {
    SIZED.iter().find(|(n, ..)| *n == name).map_or((0, 0), |&(_, low, high)| (low, high))
}
