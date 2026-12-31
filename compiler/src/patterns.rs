//! Works out whether a `match` covers every case, and which cases can never be reached.

/// A way to build a value of some type.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// An enum variant, or one type out of several errors.
    Case(usize),
    Bool(bool),
    None,
    Present,
    /// The one way to build a tuple or `data`.
    Tuple,
    /// A list with this many elements. With `gap`, it has that many or more, and the others come at that place.
    Length { count: usize, gap: Option<usize> },
    /// A number, string or character. There are always more of these.
    Literal(String),
}

#[derive(Clone, Debug)]
pub enum Pat {
    Any,
    Shape(Shape, Vec<Pat>),
    /// A list. If it is open, any number of elements can come between the two parts.
    List { before: Vec<Pat>, after: Vec<Pat>, open: bool },
}

/// Answers questions about types, so this file does not depend on the checker.
pub trait Shapes<T> {
    /// Every shape of a type, or `None` if there are too many to list.
    fn shapes(&self, ty: &T) -> Option<Vec<Shape>>;
    fn parts(&self, ty: &T, shape: &Shape) -> Vec<T>;
    fn write(&self, ty: &T, shape: &Shape, parts: &[String]) -> String;
}

/// Finds a value that `row` matches and no earlier row does, written as a pattern.
pub fn uncovered<T: Clone>(info: &impl Shapes<T>, rows: &[Vec<Pat>], row: &[Pat], types: &[T]) -> Option<Vec<String>> {
    let Some((first, rest)) = row.split_first() else {
        return rows.is_empty().then(Vec::new);
    };
    let lengths = lengths(rows.iter().map(|r| &r[0]).chain([first]));
    if lengths.is_empty() {
        return uncovered_shapes(info, rows, row, types, info.shapes(&types[0]));
    }
    // Every length up to the longest one that matters is a shape, and one more stands for all longer lists.
    let expand = |row: &[Pat]| -> Vec<Vec<Pat>> {
        let with = |first: Pat| [vec![first], row[1..].to_vec()].concat();
        let Pat::List { before, after, open } = &row[0] else { return vec![row.to_vec()] };
        let fixed = before.len() + after.len();
        lengths
            .iter()
            .filter_map(|shape| {
                let Shape::Length { count, .. } = shape else { return None };
                if *count < fixed || (!open && *count > fixed) {
                    return None;
                }
                let middle = vec![Pat::Any; count - fixed];
                Some(with(Pat::Shape(shape.clone(), [before.clone(), middle, after.clone()].concat())))
            })
            .collect()
    };
    let rows: Vec<Vec<Pat>> = rows.iter().flat_map(|r| expand(r)).collect();
    expand(&[std::slice::from_ref(first), rest].concat())
        .iter()
        .find_map(|row| uncovered_shapes(info, &rows, row, types, Some(lengths.clone())))
}

/// The lengths to tell apart, or none if no pattern looks inside a list.
fn lengths<'p>(patterns: impl Iterator<Item = &'p Pat>) -> Vec<Shape> {
    let (mut is_list, mut exact, mut front, mut back) = (false, 0, 0, 0);
    for pattern in patterns {
        if let Pat::List { before, after, open } = pattern {
            is_list = true;
            if *open {
                front = front.max(before.len());
                back = back.max(after.len());
            } else {
                exact = exact.max(before.len() + 1);
            }
        }
    }
    if !is_list {
        return Vec::new();
    }
    let most = exact.max(front + back);
    let mut out: Vec<Shape> = (0..most).map(|count| Shape::Length { count, gap: None }).collect();
    out.push(Shape::Length { count: most, gap: Some(most - back) });
    out
}

/// As `uncovered`, once lists have been replaced by the lengths they can have.
fn uncovered_shapes<T: Clone>(info: &impl Shapes<T>, rows: &[Vec<Pat>], row: &[Pat], types: &[T], all: Option<Vec<Shape>>) -> Option<Vec<String>> {
    let (first, rest) = row.split_first()?;
    let ty = &types[0];
    let into = |shape: &Shape, parts: Vec<Pat>| {
        let part_types = info.parts(ty, shape);
        let count = part_types.len();
        let rows: Vec<Vec<Pat>> = rows
            .iter()
            .filter_map(|r| {
                let mut new = match &r[0] {
                    Pat::Any => vec![Pat::Any; count],
                    Pat::Shape(s, parts) if s == shape => parts.clone(),
                    Pat::Shape(..) | Pat::List { .. } => return None,
                };
                new.extend_from_slice(&r[1..]);
                Some(new)
            })
            .collect();
        let mut row = parts;
        row.extend_from_slice(rest);
        let mut all_types = part_types;
        all_types.extend_from_slice(&types[1..]);
        let mut found = uncovered(info, &rows, &row, &all_types)?;
        let tail = found.split_off(count);
        let mut out = vec![info.write(ty, shape, &found)];
        out.extend(tail);
        Some(out)
    };
    match first {
        Pat::Shape(shape, parts) => into(shape, parts.clone()),
        Pat::Any | Pat::List { .. } => {
            let used = |shape: &Shape| rows.iter().any(|r| matches!(&r[0], Pat::Shape(s, _) if s == shape));
            if let Some(all) = &all
                && all.iter().all(used)
            {
                return all.iter().find_map(|shape| into(shape, vec![Pat::Any; info.parts(ty, shape).len()]));
            }
            let rows: Vec<Vec<Pat>> =
                rows.iter().filter(|r| matches!(r[0], Pat::Any)).map(|r| r[1..].to_vec()).collect();
            let tail = uncovered(info, &rows, rest, &types[1..])?;
            let missing = all.and_then(|all| all.into_iter().find(|shape| !used(shape)));
            let head = missing.map_or("_".into(), |shape| {
                let parts = vec!["_".to_string(); info.parts(ty, &shape).len()];
                info.write(ty, &shape, &parts)
            });
            let mut out = vec![head];
            out.extend(tail);
            Some(out)
        }
    }
}
