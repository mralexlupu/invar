//! Collections that keep an order of their own.
//!
//! - `SortedMap` holds `Entry` values in the order of their keys, and `SortedSet` its elements in order.
//! - `PriorityQueue` holds its elements from the last to the first, so that the first one can go without moving the others.
//! - `Deque` begins with the number of empty places that follow, before its first element.

use super::*;
use crate::check::{BAG, BIT_SET, BI_MAP, GRID, HASH_MAP, HASH_SET, MULTI_MAP, PRIORITY_QUEUE};
use crate::value::{MOST_BITS, bits_of, bits_value, compound_add, compound_remove, entries_of_lists, inner_map, inner_number, set_bit};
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

/// The bit for a number of a `BitSet`.
fn bit_of<'a>(item: &Value<'a>, span: Span) -> Eval<'a, usize> {
    match item {
        Value::Int(n) if (0..=MOST_BITS).contains(n) => Ok(*n as usize),
        Value::Int(n) => crash(span, format!("a `BitSet` holds numbers from 0 to {MOST_BITS}, and this is {n}")),
        _ => unsupported(span, "this"),
    }
}

impl<'a> Machine<'a, '_> {
    /// Makes a collection from its elements. Of elements of a set with the same order, the first stays.
    pub(super) fn collection(&mut self, kind: usize, items: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        match kind {
            HASH_SET => return Ok(Value::set(items)),
            HASH_MAP => return Ok(Value::Map(Arc::new(to_table(&items)))),
            DEQUE | MULTI_MAP | BAG | BI_MAP => return Ok(stored_as(kind, items)),
            BIT_SET => {
                for item in &items {
                    bit_of(item, span)?;
                }
                return Ok(stored_as(kind, items));
            }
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
            (MULTI_MAP, Value::Map(map)) => entries_of_lists(&map),
            (_, Value::Map(map)) => map.entries().map(|e| Value::Entry(Arc::new(e.clone()))).collect(),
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
            Value::Ordered(GRID, items) => Value::Ordered(GRID, parts(all(self, items)?)),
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
        if kind == BIT_SET {
            let mut bits = bits_of(&items).to_vec();
            let other = bits_of(others);
            if op == BinaryOp::Add && bits.len() < other.len() {
                bits.resize(other.len(), 0);
            }
            bits.iter_mut().zip(other).for_each(|(a, b)| if op == BinaryOp::Add { *a |= b } else { *a &= !b });
            return Ok(bits_value(&bits));
        }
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
        match kind {
            MULTI_MAP | BAG | BI_MAP => return self.compound_method(kind, items, name, first, second, span),
            BIT_SET => return self.bits_method(&items, name, &first, span),
            _ => {}
        }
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

    fn compound_method(&mut self, kind: usize, mut items: Arc<Parts<'a>>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        let map = inner_map(&items, 0);
        let count = if kind == BI_MAP { map.len() as i64 } else { inner_number(&items, 1) };
        Ok(match name {
            "length" => Value::Int(count),
            "is_empty" => Value::Bool(count == 0),
            "contains" | "contains_key" => Value::Bool(map.get(&first).is_some()),
            "contains_value" => Value::Bool(inner_map(&items, 1).get(&first).is_some()),
            "key_of" => inner_map(&items, 1).get(&first).cloned().unwrap_or(Value::None),
            "count_of" => map.get(&first).cloned().unwrap_or(Value::Int(0)),
            "get" => map.get(&first).cloned().unwrap_or_else(|| Value::list(Vec::new())),
            "keys" => Value::list(map.keys().cloned().collect()),
            "to_set" => Value::set(map.keys().cloned()),
            "to_map" => items[0].clone(),
            "values" => Value::list(in_order(kind, &items).iter().map(entry_value).collect()),
            "entries" | "to_list" => Value::list(in_order(kind, &items)),
            "most_common" => {
                let Value::Int(most) = first else { return unsupported(span, "this") };
                let Ok(most) = usize::try_from(most) else {
                    return crash(span, format!("`most_common` needs a count of 0 or more, and this is {most}"));
                };
                let number = |v: &Value| if let Value::Int(n) = v { *n } else { 0 };
                let mut all = map.entries().cloned().collect::<Vec<_>>();
                all.sort_by_key(|(_, n)| std::cmp::Reverse(number(n)));
                Value::list(all.into_iter().take(most).map(|(item, n)| Value::Tuple(parts(vec![item, n]))).collect())
            }
            "add" if kind == MULTI_MAP => {
                compound_add(kind, Arc::make_mut(&mut items), Value::Entry(Arc::new((first, second))), 1);
                Value::Ordered(kind, items)
            }
            "add" | "remove" if kind == BAG => {
                // Left out, it is 1.
                let times = if let Value::Int(times) = second { times } else { 1 };
                if times < 0 {
                    return crash(span, format!("`{name}` needs a number of times of 0 or more, and this is {times}"));
                }
                compound_add(kind, Arc::make_mut(&mut items), first, if name == "add" { times } else { -times });
                Value::Ordered(kind, items)
            }
            "remove" => {
                compound_remove(kind, Arc::make_mut(&mut items), &first);
                Value::Ordered(kind, items)
            }
            _ => return unsupported(span, "this"),
        })
    }

    fn bits_method(&mut self, items: &Parts<'a>, name: &str, first: &Value<'a>, span: Span) -> Eval<'a> {
        let bits = bits_of(items);
        let number = |n: Option<usize>| n.map_or(Value::None, |n| Value::Int(n as i64));
        let other = if let Value::Ordered(_, other) = first { bits_of(other) } else { &[] };
        Ok(match name {
            "length" => Value::Int(bits.iter().map(|b| i64::from(b.count_ones())).sum()),
            "is_empty" => Value::Bool(bits.is_empty()),
            "first" => number(bits.iter().position(|b| *b != 0).map(|i| i * 8 + bits[i].trailing_zeros() as usize)),
            "last" => number(bits.last().map(|b| bits.len() * 8 - 1 - b.leading_zeros() as usize)),
            // Numbers that it can never hold are not in it.
            "contains" => Value::Bool(matches!(first, Value::Int(n) if usize::try_from(*n).is_ok_and(|n| bits.get(n / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)))),
            "add" => {
                let mut bits = bits.to_vec();
                set_bit(&mut bits, bit_of(first, span)?, true);
                bits_value(&bits)
            }
            "remove" => {
                let mut bits = bits.to_vec();
                if let Value::Int(n) = first
                    && let Ok(n) = usize::try_from(*n)
                {
                    set_bit(&mut bits, n, false);
                }
                bits_value(&bits)
            }
            "intersect" => bits_value(&bits.iter().zip(other).map(|(a, b)| a & b).collect::<Vec<u8>>()),
            "is_subset_of" => Value::Bool(bits.len() <= other.len() && bits.iter().zip(other).all(|(a, b)| a & !b == 0)),
            "to_list" => Value::list(in_order(BIT_SET, items)),
            _ => return unsupported(span, "this"),
        })
    }

    /// `Grid(rows, columns, item)`
    pub(super) fn make_grid(&mut self, rows: &Value<'a>, columns: &Value<'a>, item: &Value<'a>, span: Span) -> Eval<'a> {
        let (Value::Int(rows), Value::Int(columns)) = (rows, columns) else { return unsupported(span, "this grid") };
        if *rows < 0 || *columns < 0 {
            return crash(span, format!("a `Grid` needs 0 or more rows and columns, and these are {rows} and {columns}"));
        }
        let mut out = vec![Value::Int(*rows), Value::Int(*columns)];
        let count = rows.checked_mul(*columns).and_then(|n| usize::try_from(n).ok());
        match count {
            Some(count) if out.try_reserve_exact(count).is_ok() => out.extend(std::iter::repeat_n(item.clone(), count)),
            _ => return crash(span, "there is not enough memory for a `Grid` of this size"),
        }
        Ok(Value::Ordered(GRID, parts(out)))
    }

    pub fn grid_method(&mut self, mut items: Arc<Parts<'a>>, name: &str, args: &[Value<'a>], span: Span) -> Eval<'a> {
        let (rows, columns) = (inner_number(&items, 0), inner_number(&items, 1));
        let number = |i: usize| if let Some(Value::Int(n)) = args.get(i) { *n } else { 0 };
        let place = |row: i64, column: i64| ((0..rows).contains(&row) && (0..columns).contains(&column)).then(|| (2 + row * columns + column) as usize);
        let outside = |what: &str, n: i64, count: i64| crash(span, format!("there is no {what} {n}; the grid has {count}, counted from 0"));
        Ok(match name {
            "rows" => Value::Int(rows),
            "columns" => Value::Int(columns),
            "get" => place(number(0), number(1)).map_or(Value::None, |i| items[i].clone()),
            "set" => match (place(number(0), number(1)), args.get(2)) {
                (Some(i), Some(item)) => {
                    Arc::make_mut(&mut items)[i] = item.clone();
                    Value::Ordered(GRID, items)
                }
                _ if !(0..rows).contains(&number(0)) => return outside("row", number(0), rows),
                _ => return outside("column", number(1), columns),
            },
            "row" if !(0..rows).contains(&number(0)) => return outside("row", number(0), rows),
            "column" if !(0..columns).contains(&number(0)) => return outside("column", number(0), columns),
            "row" => Value::list((0..columns).filter_map(|c| place(number(0), c)).map(|i| items[i].clone()).collect()),
            "column" => Value::list((0..rows).filter_map(|r| place(r, number(0))).map(|i| items[i].clone()).collect()),
            "map" => {
                let mut out = items[..2].to_vec();
                for item in &items[2..] {
                    out.push(self.call_value(&args[0], vec![item.clone()], span)?);
                }
                Value::Ordered(GRID, parts(out))
            }
            "to_list" => Value::list(items[2..].to_vec()),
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
