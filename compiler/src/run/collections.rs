//! Collections that keep an order of their own.
//!
//! - `SortedMap` holds `Entry` values in the order of their keys, and `SortedSet` its elements in order.
//! - `PriorityQueue` holds its elements from the last to the first, so that the first one can go without moving the others.
//! - `Deque` begins with the number of empty places that follow, before its first element.

use super::*;
use crate::check::{HASH_MAP, HASH_SET, PRIORITY_QUEUE};
use std::cmp::Ordering;

pub(super) fn entry_value<'a>(entry: &Value<'a>) -> Value<'a> {
    if let Value::Entry(entry) = entry { entry.1.clone() } else { Value::None }
}

/// What the order of an element depends on: the key of an entry.
fn key_of<'v, 'a>(item: &'v Value<'a>) -> &'v Value<'a> {
    if let Value::Entry(entry) = item { &entry.0 } else { item }
}

fn to_table<'a>(items: &[Value<'a>]) -> Table<'a> {
    Table::of(items.iter().filter_map(|v| if let Value::Entry(e) = v { Some((**e).clone()) } else { None }))
}

impl<'a> Machine<'a, '_> {
    /// Makes a collection from its elements. Of elements of a set with the same order, the first stays.
    pub(super) fn collection(&mut self, kind: usize, items: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        match kind {
            HASH_SET => return Ok(Value::set(items)),
            HASH_MAP => return Ok(Value::Map(Arc::new(to_table(&items)))),
            DEQUE => return Ok(stored_as(kind, items)),
            _ => {}
        }
        let keyed = items.into_iter().map(|v| (key_of(&v).clone(), v)).collect();
        let sorted = self.sort_keyed(keyed, false, span)?;
        if kind == PRIORITY_QUEUE {
            return Ok(stored_as(kind, sorted));
        }
        let mut out: Vec<Value<'a>> = Vec::with_capacity(sorted.len());
        for item in sorted {
            let is_twin = match out.last() {
                Some(last) => self.order_of(key_of(last), key_of(&item), span)?.is_eq(),
                None => false,
            };
            match out.last_mut() {
                // The value that was set last counts, as in `[1: "a", 1: "b"]`.
                Some(last) if is_twin && kind == SORTED_MAP => {
                    if let Value::Entry(entry) = last {
                        *last = Value::Entry(Arc::new((entry.0.clone(), entry_value(&item))));
                    }
                }
                _ if is_twin => {}
                _ => out.push(item),
            }
        }
        Ok(Value::Ordered(kind, parts(out)))
    }

    /// `SortedMap(map)`, `Deque(list)` and so on.
    pub(super) fn converted(&mut self, kind: usize, from: Value<'a>, span: Span) -> Eval<'a> {
        let items = match (kind, from) {
            (HASH_MAP, from @ Value::Map(_)) | (HASH_SET, from @ Value::Set(_)) => return Ok(from),
            (_, Value::Map(map)) => map.entries().iter().map(|e| Value::Entry(Arc::new(e.clone()))).collect(),
            (_, Value::Set(set)) => set.keys().cloned().collect(),
            (_, Value::List(items)) => items.to_vec(),
            _ => return unsupported(span, "this collection"),
        };
        self.collection(kind, items, span)
    }

    /// Puts the collections inside a value in order that were made without knowing the program's own orders.
    pub fn tidy(&mut self, value: Value<'a>, span: Span) -> Eval<'a> {
        if !any_inside(&value, &mut |v| matches!(v, Value::Ordered(..))) {
            return Ok(value);
        }
        let all = |m: &mut Self, items: &[Value<'a>]| items.iter().map(|v| m.tidy(v.clone(), span)).collect::<Eval<'a, Vec<_>>>();
        Ok(match &value {
            Value::Ordered(kind, items) => {
                let items = all(self, &in_order(*kind, items))?;
                self.collection(*kind, items, span)?
            }
            Value::List(items) => Value::List(parts(all(self, items)?)),
            Value::Tuple(items) => Value::Tuple(parts(all(self, items)?)),
            Value::Data(id, items) => Value::Data(*id, parts(all(self, items)?)),
            Value::Enum(id, variant, items) => Value::Enum(*id, *variant, parts(all(self, items)?)),
            Value::Distinct(id, inner) => Value::Distinct(*id, Arc::new(self.tidy((**inner).clone(), span)?)),
            Value::Entry(entry) => Value::Entry(Arc::new((self.tidy(entry.0.clone(), span)?, self.tidy(entry.1.clone(), span)?))),
            Value::Set(items) => {
                let items: Vec<_> = items.keys().cloned().collect();
                Value::set(all(self, &items)?)
            }
            Value::Map(map) => {
                let mut out = Table::default();
                for (key, value) in map.entries() {
                    out.set(self.tidy(key.clone(), span)?, self.tidy(value.clone(), span)?);
                }
                Value::Map(Arc::new(out))
            }
            _ => value,
        })
    }

    /// Where a key is or would be in a sorted map or set, and whether it is there.
    pub(super) fn find_in(&mut self, items: &[Value<'a>], key: &Value<'a>, span: Span) -> Eval<'a, (usize, bool)> {
        let (mut low, mut high) = (0, items.len());
        while low < high {
            let middle = low + (high - low) / 2;
            match self.order_of(key_of(&items[middle]), key, span)? {
                Ordering::Less => low = middle + 1,
                Ordering::Equal => return Ok((middle, true)),
                Ordering::Greater => high = middle,
            }
        }
        Ok((low, false))
    }

    /// `a + b` and `a - b` for sorted sets.
    pub(super) fn join_sets(&mut self, op: BinaryOp, a: Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a> {
        let (Value::Ordered(kind, mut items), Value::Ordered(_, others)) = (a, b) else { return unsupported(span, "this calculation") };
        for other in others.iter() {
            let (place, is_there) = self.find_in(&items, other, span)?;
            if op == BinaryOp::Add && !is_there {
                Arc::make_mut(&mut items).insert(place, other.clone());
            } else if op == BinaryOp::Sub && is_there {
                Arc::make_mut(&mut items).remove(place);
            }
        }
        Ok(Value::Ordered(kind, items))
    }

    pub fn ordered_method(&mut self, kind: usize, mut items: Arc<Parts<'a>>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        let some = |v: Option<&Value<'a>>| v.cloned().unwrap_or(Value::None);
        // What works the same way for all of them.
        {
            let held = held(kind, &items);
            match name {
                "length" => return Ok(Value::Int(held.len() as i64)),
                "is_empty" => return Ok(Value::Bool(held.is_empty())),
                "first" => return Ok(some(if kind == PRIORITY_QUEUE { held.last() } else { held.first() })),
                "last" => return Ok(some(held.last())),
                "to_list" | "entries" => return Ok(Value::list(in_order(kind, &items))),
                "keys" => return Ok(Value::list(held.iter().map(|v| key_of(v).clone()).collect())),
                "values" => return Ok(Value::list(held.iter().map(entry_value).collect())),
                _ => {}
            }
        }
        match kind {
            DEQUE => return self.deque_method(items, name, first, span),
            PRIORITY_QUEUE => {
                if name == "without_first" {
                    Arc::make_mut(&mut items).pop();
                    return Ok(Value::Ordered(kind, items));
                }
                // Before the ones that are equal, which were added earlier and so come out earlier.
                let (mut low, mut high) = (0, items.len());
                while low < high {
                    let middle = low + (high - low) / 2;
                    if self.order_of(&items[middle], &first, span)?.is_gt() { low = middle + 1 } else { high = middle }
                }
                Arc::make_mut(&mut items).insert(low, first);
                return Ok(Value::Ordered(kind, items));
            }
            _ => {}
        }
        Ok(match name {
            "contains" | "contains_key" => Value::Bool(self.find_in(&items, &first, span)?.1),
            "remove" => {
                if let (place, true) = self.find_in(&items, &first, span)? {
                    Arc::make_mut(&mut items).remove(place);
                }
                Value::Ordered(kind, items)
            }
            "floor" => match self.find_in(&items, &first, span)? {
                (place, true) => items[place].clone(),
                (place, false) => some(place.checked_sub(1).and_then(|i| items.get(i))),
            },
            "ceiling" => {
                let (place, _) = self.find_in(&items, &first, span)?;
                some(items.get(place))
            }
            "range" => {
                let (from, _) = self.find_in(&items, &first, span)?;
                let (to, is_there) = self.find_in(&items, &second, span)?;
                let to = to + usize::from(is_there);
                Value::Ordered(kind, parts(items.get(from..to).unwrap_or(&[]).to_vec()))
            }
            "map_values" | "merge" | "update" => {
                let first = if let Value::Ordered(_, other) = &first { Value::Map(Arc::new(to_table(other))) } else { first };
                // The table finds keys by `==`, and so would miss one that only has the same order.
                let first = match self.find_in(&items, &first, span) {
                    Ok((place, true)) if name == "update" => key_of(&items[place]).clone(),
                    Err(stop) if name == "update" => return Err(stop),
                    _ => first,
                };
                let changed = self.map_method(Arc::new(to_table(&items)), name, first, second, span)?;
                self.converted(kind, changed, span)?
            }
            "filter" => {
                let mut out = Vec::new();
                for item in items.iter() {
                    let values = if let Value::Entry(entry) = item { vec![entry.0.clone(), entry.1.clone()] } else { vec![item.clone()] };
                    if self.call_value(&first, values, span)?.is_true() {
                        out.push(item.clone());
                    }
                }
                Value::Ordered(kind, parts(out))
            }
            "any" | "all" => {
                let stop_at = name == "any";
                for item in items.iter() {
                    if self.call_value(&first, vec![item.clone()], span)?.is_true() == stop_at {
                        return Ok(Value::Bool(stop_at));
                    }
                }
                Value::Bool(!stop_at)
            }
            "intersect" | "is_subset_of" => {
                let Value::Ordered(_, others) = &first else { return unsupported(span, "this") };
                let mut out = Vec::new();
                for item in items.iter() {
                    if self.find_in(others, item, span)?.1 {
                        out.push(item.clone());
                    }
                }
                if name == "intersect" { Value::Ordered(kind, parts(out)) } else { Value::Bool(out.len() == items.len()) }
            }
            _ => return unsupported(span, "this"),
        })
    }

    fn deque_method(&mut self, mut items: Arc<Parts<'a>>, name: &str, item: Value<'a>, span: Span) -> Eval<'a> {
        let length = held(DEQUE, &items).len();
        match name {
            "get" => {
                let Value::Int(i) = item else { return unsupported(span, "this") };
                let found = usize::try_from(i).ok().and_then(|i| held(DEQUE, &items).get(i));
                return Ok(found.cloned().unwrap_or(Value::None));
            }
            "contains" => return Ok(Value::Bool(held(DEQUE, &items).contains(&item))),
            _ => {}
        }
        let all = Arc::make_mut(&mut items);
        if all.is_empty() {
            all.push(Value::Int(0));
        }
        let empty = if let Value::Int(empty) = all[0] { empty as usize } else { 0 };
        match name {
            "add_last" => all.push(item),
            "without_last" if length > 0 => drop(all.pop()),
            "without_first" if length > 0 => {
                all[1 + empty] = Value::Void;
                all[0] = Value::Int(empty as i64 + 1);
                // Each element moves at most once for every one that went, so this stays fast on average.
                if empty + 1 > length {
                    all.drain(1..empty + 2);
                    all[0] = Value::Int(0);
                }
            }
            "add_first" => {
                let mut empty = empty;
                if empty == 0 {
                    // Room for as many as there are, for the same reason.
                    empty = length + 1;
                    all.splice(1..1, (0..empty).map(|_| Value::Void));
                }
                all[empty] = item;
                all[0] = Value::Int(empty as i64 - 1);
            }
            _ => {}
        }
        Ok(Value::Ordered(DEQUE, items))
    }
}
