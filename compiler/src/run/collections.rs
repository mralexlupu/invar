//! The functions of `HashMap`, `SortedMap`, `Deque` and so on. `pieces` says how they keep their contents.

use super::*;
use crate::pieces::{self, Pieces, Place};
use crate::types::Coll;

impl<'a> Machine<'a, '_> {
    /// A new collection. Each item is an element, or a key and its value. Of equal keys, the last value stays.
    pub fn collect(&mut self, kind: Coll, items: Vec<Vec<Value<'a>>>, span: Span) -> Eval<'a> {
        if kind.has_order() {
            let keyed = items.into_iter().map(|row| (row[0].clone(), Value::Tuple(parts(row)))).collect();
            let mut rows: Vec<Value<'a>> = Vec::new();
            let mut last: Option<Value<'a>> = None;
            for row in self.sort_keyed(keyed, false, span)? {
                let Value::Tuple(row) = row else { continue };
                if kind.has_one_of_each()
                    && let Some(last) = &last
                    && self.order_of(last, &row[0], span)?.is_eq()
                {
                    // An element that is there stays, and a key gets the new value.
                    if kind.is_map() {
                        rows.pop();
                        rows.push(row[1].clone());
                    }
                    continue;
                }
                last = Some(row[0].clone());
                rows.extend(row.iter().cloned());
            }
            return Ok(Value::Coll(kind, pieces::from_rows(kind, rows)));
        }
        pieces::read(kind, items).or_else(|problem| crash(span, problem))
    }

    /// Where a key is or would be, and whether it is there.
    fn find_key(&mut self, kind: Coll, held: &Pieces<'a>, key: &Value<'a>, span: Span) -> Eval<'a, (Place, bool)> {
        if kind.is_hashed() {
            let hash = pieces::hash_of(key);
            let (mut at, mut row) = pieces::search::<Stop<'a>>(kind, held, &mut |row| Ok(matches!(row[0], Value::Int(h) if h < hash)))?;
            // Different keys with the same hash are next to each other.
            loop {
                match pieces::row(kind, held, (at, row)) {
                    Some(found) if found[0] != Value::Int(hash) => return Ok(((at, row), false)),
                    Some(found) if found[1] == *key => return Ok(((at, row), true)),
                    Some(_) => row += 1,
                    None if at < held.len() => (at, row) = (at + 1, 0),
                    None => return Ok(((at, row), false)),
                }
            }
        }
        let place = pieces::search(kind, held, &mut |row| Ok(self.order_of(&row[0], key, span)?.is_lt()))?;
        let is_there = match pieces::row(kind, held, place) {
            Some(found) => self.order_of(&found[0].clone(), key, span)?.is_eq(),
            None => false,
        };
        Ok((place, is_there))
    }

    /// Adds an element, or sets the value of a key.
    fn add_row(&mut self, kind: Coll, held: &mut Pieces<'a>, key: Value<'a>, value: Option<Value<'a>>, span: Span) -> Eval<'a, ()> {
        let place = match kind {
            Coll::Deque => (held.len(), 0),
            // Behind those that are equal, so the first one to come is the first one to go.
            Coll::PriorityQueue => pieces::search(kind, held, &mut |row| Ok(self.order_of(&row[0], &key, span)?.is_le()))?,
            _ => {
                let (place, is_there) = self.find_key(kind, held, &key, span)?;
                if is_there {
                    if let Some(value) = value {
                        pieces::replace(kind, held, place, value);
                    }
                    return Ok(());
                }
                place
            }
        };
        let hash = kind.is_hashed().then(|| Value::Int(pieces::hash_of(&key)));
        pieces::insert(kind, held, place, hash.into_iter().chain([key]).chain(value).collect());
        Ok(())
    }

    /// `a + b` or `a - b`. If this fails, `a` still holds something.
    pub(super) fn combine_collections(&mut self, op: BinaryOp, a: &mut Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a, ()> {
        let (Value::Coll(kind, held), Value::Coll(_, other)) = (a, b) else { return unsupported(span, "this calculation") };
        let kind = *kind;
        for row in pieces::rows(kind, other) {
            let key = &row[kind.key()];
            if op == BinaryOp::Add {
                self.add_row(kind, held, key.clone(), None, span)?;
            } else if let (place, true) = self.find_key(kind, held, key, span)? {
                pieces::remove(kind, held, place);
            }
        }
        Ok(())
    }

    /// `map[key]`
    pub(super) fn value_of_key(&mut self, kind: Coll, held: &Pieces<'a>, key: &Value<'a>, span: Span) -> Eval<'a> {
        let (place, is_there) = self.find_key(kind, held, key, span)?;
        let found = pieces::row(kind, held, place).filter(|_| is_there);
        Ok(found.and_then(|row| row.last()).cloned().unwrap_or(Value::None))
    }

    /// `map[key] = value`, where the map is at this place.
    pub(super) fn set_key(&mut self, place: &super::Place<'a>, key: Value<'a>, value: Value<'a>, span: Span) -> Eval<'a, ()> {
        let mut map = Value::Void;
        // Taken out, so that a map nobody else holds changes in place. It goes back in any case.
        self.update(place, &mut |current| {
            map = std::mem::replace(current, Value::Void);
            Ok(())
        })?;
        let result = match &mut map {
            Value::Coll(kind, held) => self.add_row(*kind, held, key, Some(value), span),
            _ => unsupported(span, "this assignment"),
        };
        self.update(place, &mut |current| {
            *current = std::mem::replace(&mut map, Value::Void);
            Ok(())
        })?;
        result
    }

    /// `HashMap(map)`, `Deque(list)` or `Deque<Int>()`
    pub(super) fn convert_to(&mut self, kind: Coll, from: Option<Value<'a>>, span: Span) -> Eval<'a> {
        let items = match from {
            None => Vec::new(),
            Some(Value::List(items)) => items.iter().map(|v| vec![v.clone()]).collect(),
            Some(Value::Map(map)) => map.entries().iter().map(|(k, v)| vec![k.clone(), v.clone()]).collect(),
            Some(_) => return unsupported(span, "this"),
        };
        self.collect(kind, items, span)
    }

    pub fn call_collection(&mut self, kind: Coll, mut held: Pieces<'a>, name: &str, args: Vec<Value<'a>>, ty: Option<&'a Ty>, span: Span) -> Eval<'a> {
        let key = kind.key();
        let mut args = args.into_iter();
        let (first, second) = (args.next().unwrap_or(Value::Void), args.next().unwrap_or(Value::Void));
        let element = |row: Option<&[Value<'a>]>| match row {
            Some(row) if kind.is_map() => Value::Entry(Arc::new((row[key].clone(), row[key + 1].clone()))),
            Some(row) => row[key].clone(),
            None => Value::None,
        };
        let end = pieces::length(kind, &held);
        let same = |held| Value::Coll(kind, held);
        Ok(match name {
            "length" => Value::Int(end as i64),
            "is_empty" => Value::Bool(held.is_empty()),
            "first" => element(pieces::rows(kind, &held).next()),
            "last" => element(end.checked_sub(1).and_then(|n| pieces::nth(kind, &held, n)).and_then(|p| pieces::row(kind, &held, p))),
            "get" => {
                let Value::Int(n) = first else { return unsupported(span, "this index") };
                let place = usize::try_from(n).ok().and_then(|n| pieces::nth(kind, &held, n));
                element(place.and_then(|p| pieces::row(kind, &held, p)))
            }
            "to_list" | "entries" => Value::list(pieces::rows(kind, &held).map(|row| element(Some(row))).collect()),
            "keys" => Value::list(pieces::rows(kind, &held).map(|row| row[key].clone()).collect()),
            "values" => Value::list(pieces::rows(kind, &held).map(|row| row[key + 1].clone()).collect()),
            "contains" if !kind.has_one_of_each() => Value::Bool(pieces::rows(kind, &held).any(|row| row[key] == first)),
            "contains" | "contains_key" => Value::Bool(self.find_key(kind, &held, &first, span)?.1),
            "remove" => {
                if let (place, true) = self.find_key(kind, &held, &first, span)? {
                    pieces::remove(kind, &mut held, place);
                }
                same(held)
            }
            "add_first" => {
                pieces::insert(kind, &mut held, (0, 0), vec![first]);
                same(held)
            }
            "without_first" | "without_last" => {
                let n = if name == "without_first" { Some(0) } else { end.checked_sub(1) };
                if let Some(place) = n.and_then(|n| pieces::nth(kind, &held, n)) {
                    pieces::remove(kind, &mut held, place);
                }
                same(held)
            }
            "floor" | "ceiling" => {
                let (place, is_there) = self.find_key(kind, &held, &first, span)?;
                if is_there || name == "ceiling" {
                    // The place can be behind the last row of a piece.
                    let place = if pieces::row(kind, &held, place).is_none() { (place.0 + 1, 0) } else { place };
                    return Ok(element(pieces::row(kind, &held, place)));
                }
                let before = match place {
                    (at, row) if row > 0 => Some((at, row - 1)),
                    (at, _) if at > 0 => match &held[at - 1] {
                        Value::List(piece) => Some((at - 1, piece.len() / kind.row() - 1)),
                        _ => None,
                    },
                    _ => None,
                };
                element(before.and_then(|p| pieces::row(kind, &held, p)))
            }
            "range" => {
                let start = pieces::search(kind, &held, &mut |row| Ok(self.order_of(&row[0], &first, span)?.is_lt()))?;
                let stop = pieces::search(kind, &held, &mut |row| Ok(self.order_of(&row[0], &second, span)?.is_le()))?;
                let mut rows = Vec::new();
                for at in start.0..held.len().min(stop.0 + 1) {
                    let Value::List(piece) = &held[at] else { continue };
                    let from = if at == start.0 { start.1 * kind.row() } else { 0 };
                    let to = if at == stop.0 { stop.1 * kind.row() } else { piece.len() };
                    rows.extend(piece[from.min(to)..to].iter().cloned());
                }
                same(pieces::from_rows(kind, rows))
            }
            "intersect" | "is_subset_of" => {
                let Value::Coll(_, other) = &first else { return unsupported(span, "this") };
                let mut rows = Vec::new();
                for row in pieces::rows(kind, &held) {
                    if self.find_key(kind, other, &row[key], span)?.1 {
                        rows.extend(row.iter().cloned());
                    }
                }
                if name == "is_subset_of" { Value::Bool(rows.len() == end * kind.row()) } else { same(pieces::from_rows(kind, rows)) }
            }
            "filter" => {
                let mut rows = Vec::new();
                for row in pieces::rows(kind, &held) {
                    if self.call_value(&first, row[key..].to_vec(), span)?.is_true() {
                        rows.extend(row.iter().cloned());
                    }
                }
                same(pieces::from_rows(kind, rows))
            }
            "map_values" => {
                let mut rows = Vec::new();
                for row in pieces::rows(kind, &held) {
                    rows.extend(row[..=key].iter().cloned());
                    rows.push(self.call_value(&first, vec![row[key + 1].clone()], span)?);
                }
                same(pieces::from_rows(kind, rows))
            }
            "set" => {
                self.add_row(kind, &mut held, first, Some(second), span)?;
                same(held)
            }
            "update" => {
                let old = self.value_of_key(kind, &held, &first, span)?;
                let new = self.call_value(&second, vec![old], span)?;
                self.add_row(kind, &mut held, first, Some(new), span)?;
                same(held)
            }
            "merge" => {
                let Value::Coll(_, other) = &first else { return unsupported(span, "this") };
                for row in pieces::rows(kind, other) {
                    let value = match self.value_of_key(kind, &held, &row[key], span)? {
                        Value::None => row[key + 1].clone(),
                        old => self.call_value(&second, vec![old, row[key + 1].clone()], span)?,
                    };
                    self.add_row(kind, &mut held, row[key].clone(), Some(value), span)?;
                }
                same(held)
            }
            // The rest works like that of a list.
            _ => {
                let list = Value::list(pieces::rows(kind, &held).map(|row| element(Some(row))).collect());
                return self.call_library("List", name, list, [first, second].into_iter().filter(|v| !matches!(v, Value::Void)).collect(), ty, span);
            }
        })
    }
}
