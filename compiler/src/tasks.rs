//! What tasks that run at the same time share: scopes, results and channels.
//!
//! A parallel task has a thread and an interpreter of its own, and can have more tasks inside it that take turns. Values
//! cross from one to another as copies, so nothing that can change is ever shared.

use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::ast::{Body, Name};
use crate::check::Captures;
use crate::value::{Env, Func, Slot, Table, Value, parts};
use crate::hub::{self, Crash, STUCK};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;

/// A value on its way to another task.
#[derive(Clone)]
pub(crate) enum Parcel<'a> {
    Void,
    None,
    Bool(bool),
    Int(i64),
    Sized(&'static str, i128),
    Float(f64),
    Decimal(Decimal),
    Date(i64),
    Str(Arc<str>),
    Bytes(Arc<[u8]>),
    Char(char),
    List(Vec<Parcel<'a>>),
    Map(Vec<(Parcel<'a>, Parcel<'a>)>),
    Set(Vec<Parcel<'a>>),
    Tuple(Vec<Parcel<'a>>),
    Entry(Box<(Parcel<'a>, Parcel<'a>)>),
    Data(usize, Vec<Parcel<'a>>),
    Enum(usize, usize, Vec<Parcel<'a>>),
    Distinct(usize, Box<Parcel<'a>>),
    Id(usize, u64),
    /// First number, count and step.
    Range(i128, i128, i128),
    Sender(Arc<SenderEnd<'a>>),
    Receiver(Arc<ReceiverEnd<'a>>),
    Mutex(Arc<Lock<'a>>),
    Atomic(Arc<AtomicI64>),
    Closure(Box<PackedClosure<'a>>),
    /// A declared function.
    Function(usize),
}

/// The code of a closure, which tasks share, and copies of what it uses.
#[derive(Clone)]
pub(crate) struct PackedClosure<'a> {
    params: &'a [Name],
    body: &'a Body,
    used: &'a Captures,
    vars: Vec<(&'a str, Parcel<'a>)>,
    this: Option<Parcel<'a>>,
}

impl<'a> PackedClosure<'a> {
    pub fn pack(params: &'a [Name], body: &'a Body, used: &'a Captures, env: &Env<'a>) -> Option<Self> {
        let pack = |name: &'a String| {
            let (_, slot) = env.vars.iter().rev().find(|(n, _)| n == name)?;
            Some((name.as_str(), Parcel::pack(&slot.borrow())?))
        };
        let this = if used.this { Some(Parcel::pack(env.this.as_ref()?)?) } else { None };
        Some(PackedClosure { params, body, used, vars: used.names.iter().map(pack).collect::<Option<_>>()?, this })
    }

    pub fn unpack(&self) -> Value<'a> {
        let vars = self.vars.iter().map(|(name, parcel)| (*name, Slot::new(parcel.unpack().into()))).collect();
        let env = Env { vars, this: self.this.as_ref().map(Parcel::unpack) };
        Value::Func(Rc::new(Func::Closure { params: self.params, body: self.body, used: Some(self.used), env }))
    }
}

impl<'a> Parcel<'a> {
    /// `None` for what belongs to one task. The checker has ruled that out.
    pub fn pack(value: &Value<'a>) -> Option<Parcel<'a>> {
        let all = |items: &[Value<'a>]| items.iter().map(Parcel::pack).collect::<Option<Vec<_>>>();
        Some(match value {
            Value::Void => Parcel::Void,
            Value::None => Parcel::None,
            Value::Bool(b) => Parcel::Bool(*b),
            Value::Int(n) => Parcel::Int(*n),
            Value::Sized(name, n) => Parcel::Sized(name, *n),
            Value::Float(n) => Parcel::Float(*n),
            Value::Decimal(n) => Parcel::Decimal(*n),
            Value::Date(n) => Parcel::Date(*n),
            Value::Str(text) => Parcel::Str(Arc::from(&**text)),
            Value::Bytes(bytes) => Parcel::Bytes(Arc::from(&**bytes)),
            Value::Char(c) => Parcel::Char(*c),
            Value::List(items) => Parcel::List(all(items)?),
            Value::Range(range) => Parcel::Range(range.first, range.count, range.step),
            Value::Map(map) => Parcel::Map(map.entries.iter().map(|(k, v)| Some((Parcel::pack(k)?, Parcel::pack(v)?))).collect::<Option<_>>()?),
            Value::Set(items) => Parcel::Set(items.keys().map(Parcel::pack).collect::<Option<_>>()?),
            Value::Tuple(items) => Parcel::Tuple(all(items)?),
            Value::Entry(entry) => Parcel::Entry(Box::new((Parcel::pack(&entry.0)?, Parcel::pack(&entry.1)?))),
            Value::Data(id, items) => Parcel::Data(*id, all(items)?),
            Value::Enum(id, variant, items) => Parcel::Enum(*id, *variant, all(items)?),
            Value::Distinct(id, inner) => Parcel::Distinct(*id, Box::new(Parcel::pack(inner)?)),
            Value::Id(ty, id) => Parcel::Id(*ty, *id),
            Value::Mutex(lock) => Parcel::Mutex(lock.clone()),
            Value::Atomic(number) => Parcel::Atomic(number.clone()),
            Value::Sender(end) => Parcel::Sender(end.clone()),
            Value::Receiver(end) => Parcel::Receiver(end.clone()),
            Value::Func(func) => match &**func {
                Func::Closure { params, body, used: Some(used), env } => Parcel::Closure(Box::new(PackedClosure::pack(params, body, used, env)?)),
                Func::Declared(id, None) => Parcel::Function(*id),
                _ => return None,
            },
            Value::Buffer(_) | Value::File(_) | Value::Entity(_) | Value::Pointer(_) | Value::Scope(_) | Value::Task(_) => return None,
        })
    }

    pub fn unpack(&self) -> Value<'a> {
        let all = |items: &[Parcel<'a>]| parts(items.iter().map(Parcel::unpack).collect());
        match self {
            Parcel::Void => Value::Void,
            Parcel::None => Value::None,
            Parcel::Bool(b) => Value::Bool(*b),
            Parcel::Int(n) => Value::Int(*n),
            Parcel::Sized(name, n) => Value::Sized(name, *n),
            Parcel::Float(n) => Value::Float(*n),
            Parcel::Decimal(n) => Value::Decimal(*n),
            Parcel::Date(n) => Value::Date(*n),
            Parcel::Str(text) => Value::text(&**text),
            Parcel::Bytes(bytes) => Value::Bytes(Rc::from(&**bytes)),
            Parcel::Char(c) => Value::Char(*c),
            Parcel::List(items) => Value::List(all(items)),
            Parcel::Range(first, count, step) => Value::Range(Rc::new(crate::value::Range { first: *first, count: *count, step: *step })),
            Parcel::Map(entries) => {
                let mut map = Table::default();
                for (key, value) in entries {
                    map.set(key.unpack(), value.unpack());
                }
                Value::Map(Rc::new(map))
            }
            Parcel::Set(items) => Value::set(items.iter().map(Parcel::unpack)),
            Parcel::Tuple(items) => Value::Tuple(all(items)),
            Parcel::Entry(entry) => Value::Entry(Rc::new((entry.0.unpack(), entry.1.unpack()))),
            Parcel::Data(id, items) => Value::Data(*id, all(items)),
            Parcel::Enum(id, variant, items) => Value::Enum(*id, *variant, all(items)),
            Parcel::Distinct(id, inner) => Value::Distinct(*id, Rc::new(inner.unpack())),
            Parcel::Id(ty, id) => Value::Id(*ty, *id),
            Parcel::Mutex(lock) => Value::Mutex(lock.clone()),
            Parcel::Atomic(number) => Value::Atomic(number.clone()),
            Parcel::Sender(end) => Value::Sender(end.clone()),
            Parcel::Receiver(end) => Value::Receiver(end.clone()),
            Parcel::Closure(closure) => closure.unpack(),
            Parcel::Function(id) => Value::Func(Rc::new(Func::Declared(*id, None))),
        }
    }
}

impl Crash for Box<Diag> {
    fn broken() -> Self {
        Box::new(Diag::new(Span::default(), "the interpreter crashed; this is a bug in Invar"))
    }
    fn stuck() -> Self {
        Box::new(Diag::new(Span::default(), STUCK))
    }
}

pub(crate) type Outcome<'a> = hub::Outcome<Parcel<'a>, Span, Box<Diag>>;
pub(crate) type Task<'a> = hub::Task<Parcel<'a>, Span, Box<Diag>>;
pub(crate) type Scope<'a> = hub::Scope<Parcel<'a>, Span, Box<Diag>>;
pub(crate) type Lock<'a> = hub::Lock<Parcel<'a>>;
pub(crate) type SenderEnd<'a> = hub::SenderEnd<Parcel<'a>>;
pub(crate) type ReceiverEnd<'a> = hub::ReceiverEnd<Parcel<'a>>;
