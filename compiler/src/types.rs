//! What a type is once names have been looked up.

use serde::{Deserialize, Deserializer, Serialize, de::Error};

/// The name of a kind of value that tasks share, which is also its group in the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SharedKind {
    Limit,
    Broadcast,
    SharedMap,
}

impl SharedKind {
    pub fn named(name: &str) -> Option<Self> {
        [SharedKind::Limit, SharedKind::Broadcast, SharedKind::SharedMap].into_iter().find(|k| k.name() == name)
    }
    pub fn name(self) -> &'static str {
        match self {
            SharedKind::Limit => "Limit",
            SharedKind::Broadcast => "Broadcast",
            SharedKind::SharedMap => "SharedMap",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Ty {
    Int,
    /// `Int32`, `UInt8` and so on.
    Sized(#[serde(deserialize_with = "sized_name")] SizedName),
    Float,
    Bool,
    Str,
    Char,
    Decimal,
    Date,
    Duration,
    /// A moment.
    Instant,
    /// An address that C code gave out. Only C code can do something with it.
    Pointer,
    Bytes,
    /// A `scope` that is running. Programs cannot write this type.
    Scope,
    /// A parallel task: its result and the errors it can fail with.
    Task(Box<Ty>, Vec<Ty>),
    /// Stages that work at the same time: what comes out, and the errors it can end with. Programs cannot write this type.
    Pipeline(Box<Ty>, Vec<Ty>),
    /// The ends of a channel.
    Sender(Box<Ty>),
    Receiver(Box<Ty>),
    /// A value that tasks share and change in turn.
    Mutex(Box<Ty>),
    /// What tasks have of an entity that lives in a domain of its own.
    Actor(Box<Ty>),
    /// `Limit`, `Broadcast<T>` or `SharedMap<K, V>`
    Shared(SharedKind, Vec<Ty>),
    /// A shared `Int`.
    Atomic,
    /// An open file.
    File,
    /// The identity of an entity, and what the type parameters of the entity stand for.
    Id(usize, Vec<Ty>),
    Void,
    /// Whole numbers from one to another. Programs cannot write this type.
    Range,
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Set(Box<Ty>),
    /// A list that changes in place.
    Buffer(Box<Ty>),
    /// One entry of a map, with `key` and `value`.
    Entry(Box<Ty>, Box<Ty>),
    Optional(Box<Ty>),
    Tuple(Vec<Ty>),
    /// `sendable` if it can go to a parallel task.
    /// `pure` if calling it has no effects.
    Func { pure: bool, sendable: bool, params: Vec<Ty>, result: Box<Ty>, fails: Vec<Ty> },
    /// A declared type: an index into the checker's list.
    Named(usize),
    /// A declared type with type parameters, and what they stand for.
    Generic(usize, Vec<Ty>),
    /// A type parameter such as `T`.
    Param(String),
    /// A caught error that may be any of several types.
    Errors(Vec<Ty>),
    /// The type of `none` before its context is known.
    None,
    /// Code that never produces a value, such as `return`.
    Never,
    /// Something wrong or not supported yet. It fits everywhere, so one problem is reported once.
    Unknown,
}

/// Name, smallest and largest value.
pub const SIZED: &[(&str, i128, i128)] = &[
    ("Int8", i8::MIN as i128, i8::MAX as i128),
    ("Int16", i16::MIN as i128, i16::MAX as i128),
    ("Int32", i32::MIN as i128, i32::MAX as i128),
    ("Int64", i64::MIN as i128, i64::MAX as i128),
    ("UInt8", 0, u8::MAX as i128),
    ("UInt16", 0, u16::MAX as i128),
    ("UInt32", 0, u32::MAX as i128),
    ("UInt64", 0, u64::MAX as i128),
];

/// One of the names in `SIZED`. Serde would take a plain reference for text that it can borrow.
type SizedName = &'static str;

/// Finds the one copy of the name that the compiler has.
fn sized_name<'de, D: Deserializer<'de>>(from: D) -> Result<&'static str, D::Error> {
    let name = String::deserialize(from)?;
    SIZED.iter().find(|(n, ..)| *n == name).map(|(n, ..)| *n).ok_or_else(|| D::Error::custom("an unknown number type"))
}

impl Ty {
    pub fn optional(self) -> Ty {
        match self {
            Ty::Optional(_) | Ty::None | Ty::Unknown => self,
            Ty::Never => Ty::None,
            _ => Ty::Optional(Box::new(self)),
        }
    }
    /// `T` for `T?`; anything else is unchanged.
    pub fn present(&self) -> &Ty {
        if let Ty::Optional(inner) = self { inner } else { self }
    }
    /// The declared type that this is, whatever its type parameters stand for.
    pub fn id(&self) -> Option<usize> {
        if let Ty::Named(id) | Ty::Generic(id, _) = self { Some(*id) } else { None }
    }
    pub fn args(&self) -> &[Ty] {
        if let Ty::Generic(_, args) = self { args } else { &[] }
    }
    pub fn is_optional(&self) -> bool {
        matches!(self, Ty::Optional(_) | Ty::None)
    }
    pub fn is_whole(&self) -> bool {
        matches!(self, Ty::Int | Ty::Sized(_))
    }
    pub fn is_number(&self) -> bool {
        self.is_whole() || matches!(self, Ty::Float | Ty::Decimal)
    }
    pub fn range(&self) -> Option<(i128, i128)> {
        match self {
            Ty::Int => Some((i64::MIN as i128, i64::MAX as i128)),
            Ty::Sized(name) => SIZED.iter().find(|(n, ..)| n == name).map(|&(_, low, high)| (low, high)),
            _ => None,
        }
    }
    /// Whether `Type name` without a value is allowed.
    pub fn has_default(&self) -> bool {
        self.is_number()
            || self.id().is_some_and(|id| id != crate::check::GRID && crate::check::collection_name(id).is_some())
            || matches!(self, Ty::Bool | Ty::Str | Ty::List(_) | Ty::Map(..) | Ty::Set(_) | Ty::Optional(_) | Ty::Unknown)
    }
    pub fn any(&self, test: &mut impl FnMut(&Ty) -> bool) -> bool {
        if test(self) {
            return true;
        }
        match self {
            Ty::List(a) | Ty::Set(a) | Ty::Optional(a) | Ty::Sender(a) | Ty::Receiver(a) | Ty::Mutex(a) | Ty::Buffer(a) | Ty::Actor(a) => a.any(test),
            Ty::Task(a, fails) | Ty::Pipeline(a, fails) => a.any(test) || fails.iter().any(|t| t.any(test)),
            Ty::Map(a, b) | Ty::Entry(a, b) => a.any(test) || b.any(test),
            Ty::Tuple(all) | Ty::Errors(all) | Ty::Generic(_, all) | Ty::Shared(_, all) => all.iter().any(|t| t.any(test)),
            // It holds only a number, so the types in it do not matter unless they are still open.
            Ty::Id(_, all) => {
                let mut open: &mut dyn FnMut(&Ty) -> bool = &mut |t| matches!(t, Ty::Param(_) | Ty::Unknown) && test(t);
                all.iter().any(|t| t.any(&mut open))
            }
            Ty::Func { params, result, fails, .. } => {
                params.iter().any(|t| t.any(test)) || result.any(test) || fails.iter().any(|t| t.any(test))
            }
            _ => false,
        }
    }
    /// Like `any`, but does not look at what a function takes and gives.
    pub fn any_held(&self, test: &mut impl FnMut(&Ty) -> bool) -> bool {
        match self {
            // The entity of an actor stays where it is.
            Ty::Func { .. } | Ty::Actor(_) => test(self),
            Ty::List(a) | Ty::Set(a) | Ty::Optional(a) | Ty::Sender(a) | Ty::Receiver(a) | Ty::Mutex(a) | Ty::Buffer(a) => test(self) || a.any_held(test),
            Ty::Map(a, b) | Ty::Entry(a, b) => test(self) || a.any_held(test) || b.any_held(test),
            Ty::Tuple(all) | Ty::Errors(all) | Ty::Generic(_, all) | Ty::Shared(_, all) => test(self) || all.iter().any(|t| t.any_held(test)),
            _ => self.any(test),
        }
    }
    pub fn is_unknown(&self) -> bool {
        self.any(&mut |t| *t == Ty::Unknown)
    }
    /// Replaces type parameters that have been worked out.
    pub fn fill(&self, known: &Known) -> Ty {
        let go = |t: &Ty| Box::new(t.fill(known));
        let all = |ts: &[Ty]| ts.iter().map(|t| t.fill(known)).collect();
        let fails = |ts: &[Ty]| fill_errors(ts, known);
        match self {
            Ty::Param(name) => known.get(name).cloned().unwrap_or_else(|| self.clone()),
            Ty::List(a) => Ty::List(go(a)),
            Ty::Set(a) => Ty::Set(go(a)),
            Ty::Buffer(a) => Ty::Buffer(go(a)),
            Ty::Sender(a) => Ty::Sender(go(a)),
            Ty::Receiver(a) => Ty::Receiver(go(a)),
            Ty::Mutex(a) => Ty::Mutex(go(a)),
            Ty::Actor(a) => Ty::Actor(go(a)),
            Ty::Shared(kind, ts) => Ty::Shared(*kind, all(ts)),
            Ty::Task(a, errors) => Ty::Task(go(a), fails(errors)),
            Ty::Pipeline(a, errors) => Ty::Pipeline(go(a), fails(errors)),
            Ty::Optional(a) => a.fill(known).optional(),
            Ty::Map(a, b) => Ty::Map(go(a), go(b)),
            Ty::Entry(a, b) => Ty::Entry(go(a), go(b)),
            Ty::Tuple(ts) => Ty::Tuple(all(ts)),
            Ty::Generic(id, ts) => Ty::Generic(*id, all(ts)),
            Ty::Id(id, ts) => Ty::Id(*id, all(ts)),
            Ty::Errors(ts) => Ty::Errors(all(ts)),
            Ty::Func { pure, sendable, params, result, fails: errors } => {
                Ty::Func { pure: *pure, sendable: *sendable, params: all(params), result: go(result), fails: fails(errors) }
            }
            _ => self.clone(),
        }
    }
}

/// As `fill`, for what something can fail with. One type parameter can stand for no error, or for several.
pub fn fill_errors(errors: &[Ty], known: &Known) -> Vec<Ty> {
    let mut out = Vec::new();
    for error in errors {
        let all = match error.fill(known) {
            Ty::Errors(all) => all,
            one => vec![one],
        };
        for error in all {
            if !out.contains(&error) {
                out.push(error);
            }
        }
    }
    out
}

/// Several errors as one type: always in the same order, so that equal ones are the same type.
pub fn errors_type(errors: &[Ty]) -> Ty {
    let mut all = fill_errors(errors, &Known::new());
    all.sort();
    if let [one] = &all[..] { one.clone() } else { Ty::Errors(all) }
}

/// Type parameters whose types have been worked out.
pub type Known = std::collections::HashMap<String, Ty>;
