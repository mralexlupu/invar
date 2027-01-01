//! Which types a saved store holds, and whether they can be saved.

use super::*;

/// Every type that a store's file holds: the store, its entities, and the types of their fields.
/// Fails with an explanation if something in it cannot be saved.
pub(crate) fn saved_types(types: &[TypeInfo], store: usize) -> Result<Vec<usize>, String> {
    let TypeKindInfo::Entity(info) = &types[store].kind else { return Ok(Vec::new()) };
    let mut found = vec![store];
    for (table, held) in &info.tables {
        if let Ty::Generic(..) = held {
            return Err(format!("the table `{table}` cannot be saved, because types with type parameters, such as `{}`, cannot be saved yet", show_type(types, held)));
        }
        found.extend(held.id());
    }
    let entities = found.len();
    let mut next = 0;
    while next < found.len() {
        let id = found[next];
        next += 1;
        let name = &types[id].name;
        let fields: Vec<(String, &Ty)> = match &types[id].kind {
            TypeKindInfo::Entity(info) => info.fields.iter().map(|f| (format!("{name}.{}", f.name), &f.ty)).collect(),
            TypeKindInfo::Data(fields) => fields.iter().map(|f| (format!("{name}.{}", f.name), &f.ty)).collect(),
            TypeKindInfo::Enum(variants) => {
                let all = variants.iter().flat_map(|(v, fields)| fields.iter().map(move |f| (format!("{name}.{v}.{}", f.name), &f.ty)));
                all.collect()
            }
            TypeKindInfo::Distinct(base) => vec![(name.clone(), base)],
            TypeKindInfo::Trait(_) => Vec::new(),
        };
        for (field, ty) in fields {
            let mut problem = None;
            ty.any(&mut |part| {
                match part {
                    Ty::Func { .. } => problem = Some("it holds a function".to_string()),
                    Ty::Pointer => problem = Some("a `Pointer` means nothing once the program has ended".into()),
                    Ty::Task(..) | Ty::Pipeline(..) | Ty::Scope | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Atomic | Ty::File => problem = Some("it belongs to the running program".into()),
                    Ty::Buffer(_) => problem = Some("a `Buffer` can change outside actions; `freeze` it and keep the list".into()),
                    Ty::Bytes => problem = Some("`Bytes` cannot be saved yet".into()),
                    Ty::Generic(id, _) => problem = Some(format!("types with type parameters, such as `{}`, cannot be saved yet", types[*id].name)),
                    Ty::Named(id) => match &types[*id].kind {
                        TypeKindInfo::Trait(_) => problem = Some(format!("`{}` can be any type", types[*id].name)),
                        TypeKindInfo::Entity(info) if info.is_store => problem = Some("it holds a store".into()),
                        TypeKindInfo::Entity(_) if !found[1..entities].contains(id) => {
                            problem = Some(format!("`{}` is in no table of `{}`", types[*id].name, types[store].name));
                        }
                        _ if !found.contains(id) => found.push(*id),
                        _ => {}
                    },
                    _ => {}
                }
                problem.is_some()
            });
            if let Some(problem) = problem {
                return Err(format!("`{field}` cannot be saved, because {problem}"));
            }
        }
    }
    // The file knows types only by name.
    for (i, id) in found.iter().enumerate() {
        if found[..i].iter().any(|other| types[*other].name == types[*id].name) {
            return Err(format!("two types named `{}` cannot be saved together", types[*id].name));
        }
    }
    let mut groups = vec![found[..entities].iter().map(|id| types[*id].name.as_str()).collect::<Vec<_>>()];
    for id in &found[..entities] {
        if let TypeKindInfo::Entity(info) = &types[*id].kind {
            groups.push(info.fields.iter().map(|f| f.name.as_str()).collect());
        }
    }
    // SQLite does not tell `Note` and `NOTE` apart.
    for names in groups {
        for (i, name) in names.iter().enumerate() {
            if let Some(twin) = names[..i].iter().find(|n| n.eq_ignore_ascii_case(name)) {
                return Err(format!("`{twin}` and `{name}` differ only in capitals, so they cannot be saved together"));
            }
        }
    }
    Ok(found)
}

/// Describes the saved types, one line for each part, so that a changed program notices old files.
/// The second value says whether an old file may lack the part.
pub(crate) fn describe_types(types: &[TypeInfo], saved: &[usize]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for &id in saved {
        let name = &types[id].name;
        let param = |start: &str, p: &ParamInfo| (format!("{start}.{}: {}", p.name, show_type(types, &p.ty)), p.has_default || p.ty.is_optional());
        match &types[id].kind {
            TypeKindInfo::Entity(info) => {
                out.push((format!("entity {name}"), true));
                for (i, field) in info.fields.iter().enumerate() {
                    let has_default = info.header.get(i).is_none_or(|p| p.has_default || p.ty.is_optional());
                    out.push((format!("{name}.{}: {}", field.name, show_type(types, &field.ty)), has_default));
                }
            }
            TypeKindInfo::Data(fields) => {
                out.push((format!("data {name}"), true));
                out.extend(fields.iter().map(|f| param(name, f)));
            }
            TypeKindInfo::Enum(variants) => {
                out.push((format!("enum {name}"), true));
                for (variant, fields) in variants {
                    out.push((format!("{name}.{variant}"), true));
                    out.extend(fields.iter().map(|f| param(&format!("{name}.{variant}"), f)));
                }
            }
            TypeKindInfo::Distinct(base) => out.push((format!("distinct {name}: {}", show_type(types, base)), true)),
            TypeKindInfo::Trait(_) => {}
        }
    }
    out
}
