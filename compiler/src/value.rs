//! Values of a running program.

use crate::ast::{Body, Name};
use crate::check::{BAG, BIT_SET, BI_MAP, DEQUE, GRID, MULTI_MAP, HASH_MAP, HASH_SET, PRIORITY_QUEUE, SORTED_MAP, collection_name, Captures, FunctionInfo, Program, TypeKindInfo};
use crate::decimal::Decimal;
use crate::tasks::{Lock, ReceiverEnd, Scope, SenderEnd, Task};
use crate::types::{SIZED, Ty};
use crate::watch::Watched;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::Relaxed};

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
    /// In microseconds.
    Duration(i64),
    /// In microseconds since 1970 began in UTC.
    Instant(i64),
    Str(Arc<str>),
    Bytes(Arc<[u8]>),
    Char(char),
    List(Arc<Parts<'a>>),
    Range(Arc<Range>),
    Map(Arc<Table<'a>>),
    /// The elements are the keys, and every value is `Void`.
    Set(Arc<Table<'a>>),
    /// A collection of the library that keeps an order, by the place of its type. See `collections.rs` for what it holds.
    Ordered(usize, Arc<Parts<'a>>),
    Buffer(Rc<Buffer<'a>>),
    /// An `Iterate`. The buffer holds its state, which each element changes.
    Sequence(Sequence, Rc<Buffer<'a>>),
    Tuple(Arc<Parts<'a>>),
    Entry(Arc<(Value<'a>, Value<'a>)>),
    Data(usize, Arc<Parts<'a>>),
    Enum(usize, usize, Arc<Parts<'a>>),
    Distinct(usize, Arc<Value<'a>>),
    Entity(Rc<Entity<'a>>),
    Id(usize, u64),
    Func(Rc<Func<'a>>),
    /// Never zero.
    Pointer(usize),
    Scope(Arc<Scope<'a>>),
    Task(Rc<Started<'a>>),
    Pipeline(Rc<crate::run::Pipeline<'a>>),
    Sender(Arc<SenderEnd<'a>>),
    Receiver(Arc<ReceiverEnd<'a>>),
    Mutex(Arc<Lock<'a>>),
    Actor(Arc<crate::run::ActorEnd<'a>>),
    Shared(crate::run::Shared<'a>),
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
    List(Arc<Parts<'a>>),
    Range(Arc<Range>),
}

impl<'a> Items<'a> {
    pub fn get(&self, i: usize) -> Option<Value<'a>> {
        match self {
            Items::List(list) => list.get(i).cloned(),
            Items::Range(range) => ((i as i128) < range.count).then(|| Value::Int(range.at(i as i128))),
        }
    }
}

/// The kinds of `Iterate` that the library makes, and the state of each.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sequence {
    /// A list or range, and the place of the next element.
    Items,
    /// The last element, the function, and whether it has begun.
    Repeat,
    /// The next state, or `none` at the end, and the function.
    Unfold,
    /// For the others, the first value is the `Iterate` they take their elements from. Then a function:
    Map,
    Filter,
    /// How many are left.
    Take,
    Drop,
    /// The function, and whether it has ended.
    TakeWhile,
    /// The next number.
    Enumerate,
    /// The other `Iterate`.
    Zip,
    /// The function, the list that it gave last, and the place in it.
    FlatMap,
    /// The size.
    Chunks,
    /// The elements so far, and the place in them once the first value is `none`.
    Cycle,
}

/// A list that changes in place. It shares its elements with a frozen list until one of them changes.
pub(crate) struct Buffer<'a> {
    pub items: Watched<Arc<Parts<'a>>>,
}

/// A task, and its result or error if that stayed on this thread.
pub(crate) struct Started<'a> {
    pub task: Arc<Task<'a>>,
    pub kept: Watched<Option<Result<Value<'a>, Value<'a>>>>,
}

/// Remembers that a value holds only plain ones, so that this is worked out once. Every change forgets it.
#[derive(Default)]
struct Plainness(AtomicBool);

impl Plainness {
    fn is_known(&self) -> bool {
        self.0.load(Relaxed)
    }
    fn note(&self) {
        self.0.store(true, Relaxed);
    }
    fn forget(&mut self) {
        *self.0.get_mut() = false;
    }
}
impl Clone for Plainness {
    fn clone(&self) -> Self {
        Plainness(self.is_known().into())
    }
}

/// The values inside another value.
#[derive(Clone, Default)]
pub(crate) struct Parts<'a>(Vec<Value<'a>>, Plainness);

impl PartialEq for Parts<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Hash for Parts<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<'a> std::ops::Deref for Parts<'a> {
    type Target = Vec<Value<'a>>;
    fn deref(&self) -> &Vec<Value<'a>> {
        &self.0
    }
}
impl<'a> std::ops::DerefMut for Parts<'a> {
    fn deref_mut(&mut self) -> &mut Vec<Value<'a>> {
        self.1.forget();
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
                Value::List(parts) | Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) | Value::Ordered(_, parts) => {
                    if let Some(mut parts) = Arc::into_inner(parts) {
                        waiting.append(&mut parts.0);
                    }
                }
                Value::Entity(entity) => {
                    if let Some(mut entity) = Rc::into_inner(entity) {
                        waiting.append(&mut entity.fields.get_mut().0);
                    }
                }
                Value::Buffer(buffer) | Value::Sequence(_, buffer) => waiting.extend(Rc::into_inner(buffer).map(|b| Value::List(b.items.into_inner()))),
                _ => {}
            }
        }
    }
}

impl<'a> From<Vec<Value<'a>>> for Parts<'a> {
    fn from(values: Vec<Value<'a>>) -> Self {
        Parts(values, Plainness::default())
    }
}

/// Shares the values inside a `data` value, tuple, list or variant.
pub(crate) fn parts(values: Vec<Value<'_>>) -> Arc<Parts<'_>> {
    Arc::new(values.into())
}

/// What an ordered collection holds, as it is stored. A `Deque` begins with the number of empty places before its first
/// element, so that the first element can go without moving the others.
pub(crate) fn held<'v, 'a>(kind: usize, items: &'v Parts<'a>) -> &'v [Value<'a>] {
    match items.first() {
        Some(Value::Int(empty)) if kind == DEQUE => &items[1 + *empty as usize..],
        _ => items,
    }
}

/// An ordered collection with these elements, which are in order already or will be put in order.
pub(crate) fn stored_as(kind: usize, mut items: Vec<Value<'_>>) -> Value<'_> {
    match kind {
        DEQUE => items.insert(0, Value::Int(0)),
        PRIORITY_QUEUE => items.reverse(),
        MULTI_MAP | BAG | BI_MAP => {
            let mut out = Value::Ordered(kind, compound_start(kind));
            if let Value::Ordered(_, held) = &mut out {
                let held = Arc::make_mut(held);
                items.into_iter().for_each(|item| compound_add(kind, held, item, 1));
            }
            return out;
        }
        BIT_SET => {
            let numbers = items.iter().filter_map(|v| if let Value::Int(n) = v { usize::try_from(*n).ok() } else { None });
            return bits_value(&numbers.fold(Vec::new(), |mut bits, n| {
                set_bit(&mut bits, n, true);
                bits
            }));
        }
        _ => {}
    }
    Value::Ordered(kind, parts(items))
}

// `MultiMap` holds a map from each key to a list, and how many values there are. `Bag` holds a map from each element to how
// often it has it, and how many there are in all. `BiMap` holds a map for each direction. `BitSet` holds its bits as `Bytes`,
// without empty bytes at the end, so that equal sets hold the same. `Grid` holds the numbers of rows and columns, and then
// its elements row by row.

fn compound_start<'a>(kind: usize) -> Arc<Parts<'a>> {
    let second = if kind == BI_MAP { Value::Map(Arc::default()) } else { Value::Int(0) };
    parts(vec![Value::Map(Arc::default()), second])
}

pub(crate) fn inner_map<'v, 'a>(held: &'v [Value<'a>], i: usize) -> &'v Table<'a> {
    match &held[i] {
        Value::Map(map) => map,
        _ => unreachable!("a collection that is made wrongly"),
    }
}

fn inner_map_mut<'v, 'a>(held: &'v mut [Value<'a>], i: usize) -> &'v mut Table<'a> {
    match &mut held[i] {
        Value::Map(map) => Arc::make_mut(map),
        _ => unreachable!("a collection that is made wrongly"),
    }
}

pub(crate) fn inner_number(held: &[Value], i: usize) -> i64 {
    if let Value::Int(n) = held[i] { n } else { 0 }
}

/// Adds an entry, or for a `Bag` an element so many times.
pub(crate) fn compound_add<'a>(kind: usize, held: &mut Parts<'a>, item: Value<'a>, times: i64) {
    if kind == BAG {
        let counts = inner_map_mut(held, 0);
        let old = if let Some(Value::Int(n)) = counts.get(&item) { *n } else { 0 };
        let new = old.saturating_add(times).max(0);
        if new == 0 { counts.remove(&item) } else { counts.set(item, Value::Int(new)) }
        held[1] = Value::Int(inner_number(held, 1).saturating_add(new - old));
        return;
    }
    let Value::Entry(entry) = item else { return };
    let (key, value) = (*entry).clone();
    if kind == BI_MAP {
        if let Some(other) = inner_map(held, 1).get(&value).cloned().filter(|other| *other != key) {
            compound_remove(kind, held, &other);
        }
        // The key keeps its place, as in a `Map`.
        if let Some(old) = inner_map(held, 0).get(&key).cloned() {
            inner_map_mut(held, 1).remove(&old);
        }
        inner_map_mut(held, 1).set(value.clone(), key.clone());
        inner_map_mut(held, 0).set(key, value);
        return;
    }
    let lists = inner_map_mut(held, 0);
    match lists.get_mut(&key) {
        Some(Value::List(list)) => Arc::make_mut(list).push(value),
        _ => lists.set(key, Value::list(vec![value])),
    }
    held[1] = Value::Int(inner_number(held, 1) + 1);
}

/// Removes a key of a `MultiMap` or `BiMap`.
pub(crate) fn compound_remove<'a>(kind: usize, held: &mut Parts<'a>, key: &Value<'a>) {
    let Some(old) = inner_map(held, 0).get(key).cloned() else { return };
    inner_map_mut(held, 0).remove(key);
    match old {
        Value::List(list) if kind == MULTI_MAP => held[1] = Value::Int(inner_number(held, 1) - list.len() as i64),
        value => inner_map_mut(held, 1).remove(&value),
    }
}

/// The largest number that a `BitSet` can hold, which then takes 128 MB.
pub(crate) const MOST_BITS: i64 = (1 << 30) - 1;

/// The entries of a `MultiMap` that is given as a map to lists.
pub(crate) fn entries_of_lists<'a>(map: &Table<'a>) -> Vec<Value<'a>> {
    let all = map.entries().filter_map(|(k, list)| if let Value::List(list) = list { Some((k, list)) } else { None });
    all.flat_map(|(k, list)| list.iter().map(|v| Value::Entry(Arc::new((k.clone(), v.clone()))))).collect()
}

pub(crate) fn bits_of<'v>(held: &'v [Value]) -> &'v [u8] {
    if let Some(Value::Bytes(bits)) = held.first() { bits } else { &[] }
}

pub(crate) fn bits_value<'a>(bits: &[u8]) -> Value<'a> {
    let end = bits.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    Value::Ordered(BIT_SET, parts(vec![Value::Bytes(bits[..end].into())]))
}

pub(crate) fn set_bit(bits: &mut Vec<u8>, n: usize, on: bool) {
    if on && n / 8 >= bits.len() {
        bits.resize(n / 8 + 1, 0);
    }
    if let Some(byte) = bits.get_mut(n / 8) {
        if on { *byte |= 1 << (n % 8) } else { *byte &= !(1 << (n % 8)) }
    }
}

pub(crate) fn grid_rows<'v, 'a>(held: &'v [Value<'a>]) -> Vec<&'v [Value<'a>]> {
    let (rows, columns) = (inner_number(held, 0) as usize, inner_number(held, 1) as usize);
    (0..rows).map(|row| &held[2 + row * columns..2 + (row + 1) * columns]).collect()
}

/// The elements of an ordered collection, from the first to the last.
pub(crate) fn in_order<'a>(kind: usize, items: &Parts<'a>) -> Vec<Value<'a>> {
    let held = held(kind, items);
    let entry = |k: &Value<'a>, v: &Value<'a>| Value::Entry(Arc::new((k.clone(), v.clone())));
    match kind {
        MULTI_MAP => {
            let lists = inner_map(held, 0).entries();
            return lists.flat_map(|(k, all)| if let Value::List(all) = all { all.iter().map(|v| entry(k, v)).collect() } else { Vec::new() }).collect();
        }
        BI_MAP => return inner_map(held, 0).entries().map(|(k, v)| entry(k, v)).collect(),
        BAG => {
            let counts = inner_map(held, 0).entries();
            return counts.flat_map(|(item, n)| std::iter::repeat_n(item.clone(), if let Value::Int(n) = n { *n as usize } else { 0 })).collect();
        }
        BIT_SET => {
            let bits = bits_of(held).iter().enumerate();
            return bits.flat_map(|(i, byte)| (0..8).filter(move |b| byte & (1 << b) != 0).map(move |b| Value::Int((i * 8 + b) as i64))).collect();
        }
        GRID => return held[2..].to_vec(),
        _ => {}
    }
    // The first element of a queue is the last one here, where it can go without moving the others.
    if kind == PRIORITY_QUEUE { held.iter().rev().cloned().collect() } else { held.to_vec() }
}

/// A value that nothing can change, with everything in it: text, numbers, and lists or `data` made of them. Threads can share it.
pub(crate) struct Plain<'a>(Value<'a>);

// SAFETY: `new` lets in only values whose counters are atomic all the way down. None of them has a part that can change
// without `&mut`, except for `Plainness`, which is atomic, and what tasks are meant to share, which has its own locks.
unsafe impl Send for Plain<'_> {}
unsafe impl Sync for Plain<'_> {}

impl<'a> Plain<'a> {
    /// `None` if it holds something that belongs to one thread.
    pub fn new(value: &Value<'a>) -> Option<Self> {
        is_plain(value).then(|| Plain(value.clone()))
    }
    pub fn value(&self) -> Value<'a> {
        self.0.clone()
    }
}

impl PartialEq for Plain<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for Plain<'_> {}
impl Hash for Plain<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl Clone for Plain<'_> {
    fn clone(&self) -> Self {
        Plain(self.0.clone())
    }
}

fn is_plain(value: &Value) -> bool {
    // Not by recursion, because a chain of values can be long.
    let mut waiting = vec![value];
    let mut seen: Vec<&Plainness> = Vec::new();
    while let Some(value) = waiting.pop() {
        match value {
            Value::List(parts) | Value::Tuple(parts) | Value::Data(_, parts) | Value::Enum(_, _, parts) | Value::Ordered(_, parts) => {
                if !parts.1.is_known() {
                    seen.push(&parts.1);
                    waiting.extend(parts.0.iter().filter(|v| !is_simple(v)));
                }
            }
            Value::Map(table) | Value::Set(table) => {
                if !table.plainness.is_known() {
                    seen.push(&table.plainness);
                    waiting.extend(table.entries().flat_map(|(k, v)| [k, v]).filter(|v| !is_simple(v)));
                }
            }
            Value::Entry(entry) => waiting.extend([&entry.0, &entry.1]),
            Value::Distinct(_, inner) => waiting.push(inner),
            _ if is_simple(value) => {}
            _ => return false,
        }
    }
    seen.into_iter().for_each(Plainness::note);
    true
}

/// Plain, and without values inside.
fn is_simple(value: &Value) -> bool {
    match value {
        Value::Void | Value::None | Value::Bool(_) | Value::Int(_) | Value::Sized(..) | Value::Float(_) | Value::Decimal(_) => true,
        Value::Date(_) | Value::Duration(_) | Value::Instant(_) | Value::Str(_) | Value::Bytes(_) | Value::Char(_) | Value::Range(_) | Value::Id(..) => true,
        // Made to be shared.
        Value::Sender(_) | Value::Receiver(_) | Value::Mutex(_) | Value::Actor(_) | Value::Shared(_) | Value::Atomic(_) => true,
        // Listed in full, so that a new kind of value is not forgotten here.
        Value::List(_) | Value::Map(_) | Value::Set(_) | Value::Ordered(..) | Value::Tuple(_) | Value::Entry(_) | Value::Data(..) | Value::Enum(..) | Value::Distinct(..) => false,
        Value::Buffer(_) | Value::Sequence(..) | Value::Entity(_) | Value::Func(_) | Value::Pointer(_) | Value::Scope(_) | Value::Task(_) | Value::Pipeline(_) | Value::File(_) => false,
    }
}

/// An entity or a store.
pub(crate) struct Entity<'a> {
    pub ty: usize,
    pub id: u64,
    pub fields: Watched<Parts<'a>>,
    /// For a store: the contents of each table.
    pub tables: Watched<Vec<Arc<Parts<'a>>>>,
    /// Kept in a table, or a store itself.
    pub stored: Cell<bool>,
    pub removed: Cell<bool>,
    /// The address of the store whose table holds it, or 0.
    pub owner: Cell<usize>,
    /// Which of that store's tables it is in, counted from 1. It is 0 for the store itself.
    pub place: Cell<usize>,
    /// Goes up with every change.
    pub version: Cell<u64>,
    /// The values of its `lazy` properties.
    pub lazy: Watched<Vec<Remembered<'a>>>,
    /// For a store: an action waits for what its `after` does, as tests want it.
    pub waits: Cell<bool>,
}

/// The value of a `lazy` property, and what it was made from.
pub(crate) struct Remembered<'a> {
    /// The address of its code.
    pub code: usize,
    pub value: Value<'a>,
    pub reads: Rc<Reads<'a>>,
    /// The number of the domain when this was last found to be right.
    pub checked: u64,
}

/// What some code read.
#[derive(Default)]
pub(crate) struct Reads<'a> {
    /// The entities, by address, and their versions.
    pub entities: HashMap<usize, (Weak<Entity<'a>>, u64)>,
    /// It searched the stores for links, so any change can matter. This is how many stores there were.
    pub stores: Option<usize>,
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
    /// `f.then(g)`
    Joined(Value<'a>, Value<'a>),
    /// `f.partial(value)`
    Partial(Value<'a>, Value<'a>),
    /// A library function, its group, the value it belongs to and its result type.
    Library(&'static str, &'static crate::ast::Function, Value<'a>, Option<&'a Ty>),
}

/// The names visible at some point in the program.
#[derive(Clone, Default)]
pub(crate) struct Env<'a> {
    pub vars: Vec<(&'a str, Slot<'a>)>,
    pub this: Option<Value<'a>>,
    pub kinds: Kinds<'a>,
}

/// What number types the type parameters around some code stand for, if there are any.
pub(crate) type Kinds<'a> = Option<Arc<[(&'a str, &'a Ty)]>>;

/// A map that remembers the order in which keys were added.
#[derive(Clone, Default)]
pub(crate) struct Table<'a> {
    /// A removed entry leaves `Void` behind, which is never a key. So the others keep their places.
    entries: Vec<(Value<'a>, Value<'a>)>,
    places: HashMap<Value<'a>, usize>,
    plainness: Plainness,
}

fn is_entry(entry: &(Value, Value)) -> bool {
    !matches!(entry.0, Value::Void)
}

impl<'a> Table<'a> {
    pub fn of(entries: impl IntoIterator<Item = (Value<'a>, Value<'a>)>) -> Self {
        let mut table = Table::default();
        entries.into_iter().for_each(|(key, value)| table.set(key, value));
        table
    }
    /// In the order in which the keys were added.
    pub fn entries(&self) -> impl Iterator<Item = &(Value<'a>, Value<'a>)> + Clone {
        self.entries.iter().filter(|e| is_entry(e))
    }
    /// The same with gaps, for going through it in pieces.
    pub fn slots(&self) -> &[(Value<'a>, Value<'a>)] {
        &self.entries
    }
    pub fn len(&self) -> usize {
        self.places.len()
    }
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }
    pub fn get(&self, key: &Value<'a>) -> Option<&Value<'a>> {
        self.places.get(key).map(|&i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, key: &Value<'a>) -> Option<&mut Value<'a>> {
        self.plainness.forget();
        self.places.get(key).map(|&i| &mut self.entries[i].1)
    }
    pub fn set(&mut self, key: Value<'a>, value: Value<'a>) {
        self.plainness.forget();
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
        self.plainness.forget();
        self.entries.retain(|entry| is_entry(entry) && test(&entry.0));
        self.places = self.entries.iter().enumerate().map(|(i, (key, _))| (key.clone(), i)).collect();
    }
    pub fn keys(&self) -> impl Iterator<Item = &Value<'a>> {
        self.entries().map(|(key, _)| key)
    }
    pub fn remove(&mut self, key: &Value<'a>) {
        let Some(i) = self.places.remove(key) else { return };
        self.entries[i] = (Value::Void, Value::Void);
        // Tidying up takes as long as the removals since the last time, so each costs little.
        if self.entries.len() > 2 * self.places.len() {
            self.entries.retain(is_entry);
            for (i, (key, _)) in self.entries.iter().enumerate() {
                if let Some(place) = self.places.get_mut(key) {
                    *place = i;
                }
            }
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
            (Date(a), Date(b)) | (Duration(a), Duration(b)) | (Instant(a), Instant(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Char(a), Char(b)) => a == b,
            (List(a), List(b)) | (Tuple(a), Tuple(b)) => a == b,
            (Map(a), Map(b)) | (Set(a), Set(b)) => {
                a.len() == b.len() && a.entries().all(|(k, v)| b.get(k) == Some(v))
            }
            (Ordered(s, a), Ordered(t, b)) => s == t && held(*s, a) == held(*t, b),
            (Range(a), Range(b)) => a == b,
            (Entry(a), Entry(b)) => a == b,
            (Data(s, a), Data(t, b)) => s == t && a == b,
            (Enum(s, i, a), Enum(t, j, b)) => s == t && i == j && a == b,
            (Distinct(s, a), Distinct(t, b)) => s == t && a == b,
            (Entity(a), Entity(b)) => Rc::ptr_eq(a, b),
            (Buffer(a), Buffer(b)) | (Sequence(_, a), Sequence(_, b)) => Rc::ptr_eq(a, b),
            (File(a), File(b)) => Rc::ptr_eq(a, b),
            (Id(s, a), Id(t, b)) => s == t && a == b,
            (Func(a), Func(b)) => Rc::ptr_eq(a, b),
            (Pointer(a), Pointer(b)) => a == b,
            (Bytes(a), Bytes(b)) => a == b,
            (Scope(a), Scope(b)) => Arc::ptr_eq(a, b),
            (Task(a), Task(b)) => Rc::ptr_eq(a, b),
            (Pipeline(a), Pipeline(b)) => Rc::ptr_eq(a, b),
            (Sender(a), Sender(b)) => Arc::ptr_eq(a, b),
            (Receiver(a), Receiver(b)) => Arc::ptr_eq(a, b),
            (Mutex(a), Mutex(b)) => Arc::ptr_eq(a, b),
            (Actor(a), Actor(b)) => Arc::ptr_eq(a, b),
            (Shared(a), Shared(b)) => a.is_same(b),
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
            Void | None | Float(_) | Range(_) | Sequence(..) | Buffer(_) | File(_) | Func(_) | Scope(_) | Task(_) | Pipeline(_) | Sender(_) | Receiver(_) | Mutex(_) | Actor(_) | Shared(_) | Atomic(_) => {}
            Bool(a) => a.hash(state),
            Int(a) | Date(a) | Duration(a) | Instant(a) => a.hash(state),
            Sized(_, a) => a.hash(state),
            Decimal(a) => a.hash(state),
            Str(a) => a.hash(state),
            Bytes(a) => a.hash(state),
            Char(a) => a.hash(state),
            List(a) | Tuple(a) | Data(_, a) => a.hash(state),
            Ordered(kind, a) => held(*kind, a).hash(state),
            // Equal maps and sets may differ in order.
            Map(a) | Set(a) => a.len().hash(state),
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
    pub fn text(text: impl Into<Arc<str>>) -> Self {
        Value::Str(text.into())
    }
    pub fn list(items: Vec<Value<'a>>) -> Self {
        Value::List(parts(items))
    }
    /// Elements that are there already keep their first place.
    pub fn set(items: impl IntoIterator<Item = Value<'a>>) -> Self {
        let mut table = Table::default();
        items.into_iter().for_each(|item| table.set(item, Value::Void));
        Value::Set(Arc::new(table))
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
            (Int(a), Int(b)) | (Date(a), Date(b)) | (Duration(a), Duration(b)) | (Instant(a), Instant(b)) => Some(a.cmp(b)),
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
            (Value::Float(_), Ty::Float) | (Value::Decimal(_), Ty::Decimal) | (Value::Date(_), Ty::Date) | (Value::Duration(_), Ty::Duration) | (Value::Instant(_), Ty::Instant) => true,
            (Value::Str(_), Ty::Str) | (Value::Char(_), Ty::Char) | (Value::Pointer(_), Ty::Pointer) | (Value::Bytes(_), Ty::Bytes) => true,
            (Value::Sized(a, _), Ty::Sized(b)) => a == b,
            (Value::None, Ty::Optional(_)) => true,
            (value, Ty::Optional(inner)) => value.has_type(inner),
            (Value::List(items), Ty::List(ty)) => items.iter().all(|v| v.has_type(ty)),
            (Value::Map(map), Ty::Map(k, v)) => map.entries().all(|(a, b)| a.has_type(k) && b.has_type(v)),
            (Value::Set(items), Ty::Set(ty)) => items.keys().all(|v| v.has_type(ty)),
            (Value::Tuple(items), Ty::Tuple(types)) => {
                items.len() == types.len() && items.iter().zip(types).all(|(v, t)| v.has_type(t))
            }
            // The checker lets nothing depend on what type parameters stand for while the program runs.
            (_, Ty::Param(_)) => true,
            (Value::Ordered(kind, _), Ty::Generic(id, _) | Ty::Named(id)) => kind == id,
            (Value::Data(id, _) | Value::Enum(id, ..) | Value::Distinct(id, _), Ty::Named(ty) | Ty::Generic(ty, _)) => id == ty,
            (Value::Entity(entity), Ty::Named(ty) | Ty::Generic(ty, _)) => entity.ty == *ty,
            (Value::Id(id, _), Ty::Id(ty, _)) => id == ty,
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
            Ty::Map(..) => Value::Map(Arc::default()),
            Ty::Set(_) | Ty::Generic(HASH_SET, _) => Value::Set(Arc::default()),
            Ty::Generic(HASH_MAP, _) => Value::Map(Arc::default()),
            Ty::Generic(id, _) | Ty::Named(id) if *id != GRID && collection_name(*id).is_some() => stored_as(*id, Vec::new()),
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
        Value::Duration(micros) => crate::time::show_duration(*micros),
        Value::Instant(micros) => crate::time::show_instant(*micros),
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
        Value::Pipeline(_) => "a pipeline".into(),
        Value::Mutex(_) => "a mutex".into(),
        Value::Actor(_) => "an actor".into(),
        Value::Shared(_) => "a shared value".into(),
        Value::Buffer(_) => "a buffer".into(),
        Value::Sequence(..) => "a sequence".into(),
        Value::File(_) => "a file".into(),
        Value::Atomic(_) => "an atomic".into(),
        Value::Pointer(address) => format!("Pointer({address:#x})"),
        Value::List(items) => format!("[{}]", all(items)),
        Value::Map(map) if map.is_empty() => "[:]".into(),
        Value::Map(map) => {
            let entry = |(k, v): &(Value, Value)| format!("{}: {}", show(program, k, true), show(program, v, true));
            format!("[{}]", map.entries().map(entry).collect::<Vec<_>>().join(", "))
        }
        Value::Ordered(SORTED_MAP | BI_MAP | MULTI_MAP, items) if in_order(if let Value::Ordered(kind, _) = value { *kind } else { SORTED_MAP }, items).is_empty() => "[:]".into(),
        Value::Ordered(GRID, items) => format!("[{}]", grid_rows(items).iter().map(|row| format!("[{}]", all(row))).collect::<Vec<_>>().join(", ")),
        Value::Ordered(kind, items) => format!("[{}]", all(&in_order(*kind, items))),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_keeps_its_order_while_entries_go() {
        let (mut table, mut plain) = (Table::default(), Vec::<(i64, i64)>::new());
        let mut random: u64 = 3;
        for step in 0..20_000 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let n = (random >> 40) as i64 % 400;
            if (random >> 20).is_multiple_of(if step % 4000 < 2000 { 4 } else { 2 }) {
                table.remove(&Value::Int(n));
                plain.retain(|(k, _)| *k != n);
            } else {
                table.set(Value::Int(n), Value::Int(step));
                match plain.iter_mut().find(|(k, _)| *k == n) {
                    Some(entry) => entry.1 = step,
                    None => plain.push((n, step)),
                }
            }
            assert_eq!(table.len(), plain.len());
            assert!(table.slots().len() <= 2 * table.len() + 1);
            if step % 100 == 0 {
                let same = |(a, b): (&(Value, Value), &(i64, i64))| a.0 == Value::Int(b.0) && a.1 == Value::Int(b.1);
                assert!(table.entries().zip(&plain).all(same) && table.entries().count() == plain.len());
                assert!(plain.iter().all(|(k, v)| table.get(&Value::Int(*k)) == Some(&Value::Int(*v))));
            }
        }
    }
}
