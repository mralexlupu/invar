//! Works out whether a `match` covers every case, and which cases can never be reached.

/// A way to build a value of some type.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// An enum variant, or one type out of several errors.
    Case(usize),
    Bool(bool),
    None,
    Present,
    Tuple,
    /// A number, string or character. There are always more of these.
    Literal(String),
}

#[derive(Clone, Debug)]
pub enum Pat {
    Any,
    Shape(Shape, Vec<Pat>),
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
                    Pat::Shape(..) => return None,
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
        Pat::Any => {
            let all = info.shapes(ty);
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
