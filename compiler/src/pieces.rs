//! How `HashMap`, `HashSet`, `SortedMap`, `SortedSet`, `Deque` and `PriorityQueue` keep their contents.
//!
//! Each is a list of pieces, and a piece is a list of values. So a change copies one piece at most, even if something else
//! still holds the old version. Several values that belong together are a row: a key and its value, for example. A row
//! never spans two pieces, and no piece is empty.

use crate::types::{Coll, Ty};
use crate::value::{Parts, Value, parts};
use std::cmp::Ordering;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

/// How many rows a new piece gets. One with twice as many is split.
const ROWS: usize = 128;

pub(crate) type Pieces<'a> = Arc<Parts<'a>>;

impl Coll {
    /// How many values belong together. Those with hashes start with the hash, and then comes the key.
    pub fn row(self) -> usize {
        match self {
            Coll::HashMap => 3,
            Coll::HashSet | Coll::SortedMap => 2,
            Coll::SortedSet | Coll::Deque | Coll::PriorityQueue => 1,
        }
    }
    /// The place of the key or element in a row.
    pub fn key(self) -> usize {
        usize::from(self.is_hashed())
    }
}

/// The same for the same value, whenever the program runs. So the order of a `HashMap` depends only on what is in it.
pub(crate) fn hash_of(value: &Value) -> i64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish() as i64
}

fn piece<'p, 'a>(pieces: &'p Parts<'a>, at: usize) -> &'p [Value<'a>] {
    if let Value::List(piece) = &pieces[at] { piece } else { &[] }
}

pub(crate) fn rows<'p, 'a>(kind: Coll, pieces: &'p Parts<'a>) -> impl Iterator<Item = &'p [Value<'a>]> + Clone {
    (0..pieces.len()).flat_map(move |at| piece(pieces, at).chunks_exact(kind.row()))
}

pub(crate) fn length(kind: Coll, pieces: &Parts) -> usize {
    (0..pieces.len()).map(|at| piece(pieces, at).len()).sum::<usize>() / kind.row()
}

/// Makes the pieces from rows that are in the right order.
pub(crate) fn from_rows<'a>(kind: Coll, values: Vec<Value<'a>>) -> Pieces<'a> {
    let mut out = Vec::with_capacity(values.len() / (ROWS * kind.row()) + 1);
    let mut values = values.into_iter();
    loop {
        let piece: Vec<Value<'a>> = values.by_ref().take(ROWS * kind.row()).collect();
        if piece.is_empty() {
            return parts(out);
        }
        out.push(Value::list(piece));
    }
}

/// A piece, and a row in it. It can be just after the last row of the last piece.
pub(crate) type Place = (usize, usize);

pub(crate) fn row<'p, 'a>(kind: Coll, pieces: &'p Parts<'a>, (at, row): Place) -> Option<&'p [Value<'a>]> {
    if at >= pieces.len() { None } else { piece(pieces, at).chunks_exact(kind.row()).nth(row) }
}

/// The place of the nth row.
pub(crate) fn nth(kind: Coll, pieces: &Parts, mut n: usize) -> Option<Place> {
    for at in 0..pieces.len() {
        let rows = piece(pieces, at).len() / kind.row();
        if n < rows {
            return Some((at, n));
        }
        n -= rows;
    }
    None
}

/// The first place whose row is not before what is looked for. `is_before` can fail, because a type can have its own order.
pub(crate) fn search<'a, E>(kind: Coll, pieces: &Parts<'a>, is_before: &mut dyn FnMut(&[Value<'a>]) -> Result<bool, E>) -> Result<Place, E> {
    let mut first = |count: usize, row: &dyn Fn(usize) -> std::ops::Range<usize>, values: &dyn Fn(usize) -> usize| -> Result<usize, E> {
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = (low + high) / 2;
            if is_before(&piece(pieces, values(middle))[row(middle)])? { low = middle + 1 } else { high = middle }
        }
        Ok(low)
    };
    let size = kind.row();
    // The last row of a piece says whether the whole piece is before.
    let at = first(pieces.len(), &|i| { let end = piece(pieces, i).len(); end - size..end }, &|i| i)?;
    if at == pieces.len() {
        return Ok((at, 0));
    }
    let row = first(piece(pieces, at).len() / size, &|i| i * size..(i + 1) * size, &|_| at)?;
    Ok((at, row))
}

/// Puts a row in front of the one at this place. Behind the last piece means at its end.
pub(crate) fn insert<'a>(kind: Coll, pieces: &mut Pieces<'a>, (at, row): Place, values: Vec<Value<'a>>) {
    let size = kind.row();
    let (at, start) = match pieces.len() {
        0 => {
            Arc::make_mut(pieces).push(Value::list(values));
            return;
        }
        count if at >= count => (count - 1, piece(pieces, count - 1).len()),
        _ => (at, row * size),
    };
    let pieces = Arc::make_mut(pieces);
    let Value::List(piece) = &mut pieces[at] else { return };
    let piece = Arc::make_mut(piece);
    piece.splice(start..start, values);
    if piece.len() > 2 * ROWS * size {
        // At the end of a growing collection, full pieces stay behind.
        let keep = if start + size == piece.len() { 2 * ROWS * size } else { ROWS * size };
        let rest = piece.split_off(keep);
        pieces.insert(at + 1, Value::list(rest));
    }
}

pub(crate) fn remove<'a>(kind: Coll, pieces: &mut Pieces<'a>, (at, row): Place) {
    let pieces = Arc::make_mut(pieces);
    let Some(Value::List(piece)) = pieces.get_mut(at) else { return };
    let size = kind.row();
    let piece = Arc::make_mut(piece);
    piece.drain(row * size..(row + 1) * size);
    let left = piece.len();
    if left == 0 {
        pieces.remove(at);
    } else if left < ROWS / 4 * size
        && let Some(Value::List(next)) = pieces.get(at + 1)
        && next.len() + left <= ROWS * size
    {
        // Small pieces would add up.
        let Value::List(next) = pieces.remove(at + 1) else { return };
        if let Value::List(piece) = &mut pieces[at] {
            Arc::make_mut(piece).extend(next.iter().cloned());
        }
    }
}

/// Replaces the value of a row in a map.
pub(crate) fn replace<'a>(kind: Coll, pieces: &mut Pieces<'a>, (at, row): Place, value: Value<'a>) {
    if let Some(Value::List(piece)) = Arc::make_mut(pieces).get_mut(at) {
        Arc::make_mut(piece)[(row + 1) * kind.row() - 1] = value;
    }
}

/// The order of two values that needs nothing of the program, or `None` if they could have an order of their own.
fn plain_order<'a>(a: &Value<'a>, b: &Value<'a>) -> Option<Ordering> {
    match (a, b) {
        (Value::Tuple(a), Value::Tuple(b)) => {
            for (a, b) in a.iter().zip(b.iter()) {
                let order = plain_order(a, b)?;
                if order.is_ne() {
                    return Some(order);
                }
            }
            Some(Ordering::Equal)
        }
        (Value::Data(..) | Value::Enum(..) | Value::Distinct(..), _) => None,
        _ => Some(crate::library::total_order(a, b)),
    }
}

/// Whether `plain_order` works for a type.
pub(crate) fn has_plain_order(ty: &Ty) -> bool {
    if let Ty::Tuple(parts) = ty { parts.iter().all(has_plain_order) } else { ty.id().is_none() }
}

/// Makes a collection from what was read from a file. Each item is an element, or a key and its value.
pub(crate) fn read<'a>(kind: Coll, mut items: Vec<Vec<Value<'a>>>) -> Result<Value<'a>, String> {
    if kind.is_hashed() {
        items.iter_mut().for_each(|row| row.insert(0, Value::Int(hash_of(&row[0]))));
    }
    if kind != Coll::Deque {
        if items.iter().any(|row| plain_order(&row[0], &row[0]).is_none()) {
            return Err(format!("a `{}` of this type cannot be read, because the order is the program's own", kind.name()));
        }
        items.sort_by(|a, b| plain_order(&a[0], &b[0]).unwrap_or(Ordering::Equal));
    }
    if kind.has_one_of_each() {
        // The last value of a key stays.
        items.reverse();
        items.dedup_by(|a, b| a[kind.key()] == b[kind.key()]);
        items.reverse();
    }
    Ok(Value::Coll(kind, from_rows(kind, items.into_iter().flatten().collect())))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Does the same changes to pieces and to a plain list.
    #[test]
    fn pieces_hold_what_a_list_would() {
        let number = |v: &[Value]| if let Value::Int(n) = v[0] { n } else { panic!() };
        let (mut pieces, mut list) = (Pieces::default(), Vec::<i64>::new());
        let mut random: u64 = 7;
        for step in 0..20_000 {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let n = (random >> 40) as i64 % 5000;
            let place = search::<()>(Coll::SortedSet, &pieces, &mut |row| Ok(number(row) < n)).unwrap();
            let index = list.partition_point(|x| *x < n);
            let is_there = row(Coll::SortedSet, &pieces, place).is_some_and(|r| number(r) == n);
            assert_eq!(is_there, list.get(index) == Some(&n));
            // It grows at first and then shrinks to nothing.
            let grows = step < 10_000;
            if is_there && (!grows || random.is_multiple_of(3)) {
                remove(Coll::SortedSet, &mut pieces, place);
                list.remove(index);
            } else if !is_there && grows {
                let old = pieces.clone();
                insert(Coll::SortedSet, &mut pieces, place, vec![Value::Int(n)]);
                assert_eq!(length(Coll::SortedSet, &old), list.len());
                list.insert(index, n);
            }
            if step % 500 == 0 {
                assert!(rows(Coll::SortedSet, &pieces).map(number).eq(list.iter().copied()));
                assert!((0..pieces.len()).all(|at| !piece(&pieces, at).is_empty() && piece(&pieces, at).len() <= 2 * ROWS));
                assert_eq!(nth(Coll::SortedSet, &pieces, list.len()), None);
            }
        }
        assert!(rows(Coll::SortedSet, &pieces).map(number).eq(list.iter().copied()));
    }
}
