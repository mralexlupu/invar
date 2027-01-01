//! Descriptions of the types in a store's file, one line for each part. The runtime of compiled programs uses this file too.

use std::collections::HashMap;

/// Checks that nothing in a file saved with the types `old` is lost or missing with the types `new`.
/// `empty` lists the entity types of which the file has none.
pub(crate) fn compare(old: &[String], new: &[(String, bool)], empty: &[&str]) -> Result<(), String> {
    let split = |line: &str| line.split_once(": ").map_or((line.to_string(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
    let is_empty = |part: &str| {
        let part = part.strip_prefix("entity ").unwrap_or(part);
        empty.contains(&part.split('.').next().unwrap_or(part))
    };
    let plain = |part: &str| part.rsplit(' ').next().unwrap_or(part).to_string();
    for line in old {
        let (part, was) = split(line);
        if is_empty(&part) || new.iter().any(|(l, _)| l == line) {
            continue;
        }
        return Err(match new.iter().map(|(l, _)| split(l)).find(|(p, _)| *p == part) {
            Some((_, is)) => format!("`{}` was `{was}` when it was saved, and is `{is}` now", plain(&part)),
            None => format!("it has `{}`, which this program does not have", plain(&part)),
        });
    }
    for (line, can_be_missing) in new {
        let (part, _) = split(line);
        if *can_be_missing || is_empty(&part) || old.contains(line) {
            continue;
        }
        let Some((owner, _)) = part.rsplit_once('.') else { continue };
        if old.iter().any(|l| l == owner || l.split_once(' ').is_some_and(|(_, name)| name == owner)) {
            return Err(format!("it was saved without `{part}`, which has no default"));
        }
    }
    Ok(())
}

/// `Decimal` was called `Money` at first. This changes older descriptions, unless they have their own `Money`.
pub(crate) fn rename_money(lines: &mut [String]) {
    if lines.iter().any(|l| ["entity Money", "data Money", "enum Money"].contains(&l.as_str()) || l.starts_with("distinct Money: ")) {
        return;
    }
    let names = HashMap::from([("Money".to_string(), "Decimal".to_string())]);
    for line in lines.iter_mut().filter(|l| !l.starts_with("rule ")) {
        if let Some((path, ty)) = line.split_once(": ") {
            *line = format!("{path}: {}", rename_words(ty, &names));
        }
    }
}

/// The names in a written type.
pub(crate) fn words(ty: &str) -> impl Iterator<Item = &str> {
    ty.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty())
}

pub(crate) fn rename_words(ty: &str, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = ty;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        out.push_str(names.get(word).map_or(word, String::as_str));
        let gap = after.find(|c: char| c.is_alphanumeric() || c == '_').unwrap_or(after.len());
        out.push_str(&after[..gap]);
        rest = &after[gap..];
    }
    out
}
