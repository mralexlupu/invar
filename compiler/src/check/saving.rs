//! Which types a saved store holds, and whether they can be saved.

use super::*;

/// Every type that a store's file holds: the store, its entities, and the types of their fields.
/// Fails with an explanation if something in it cannot be saved.
pub(crate) fn saved_types(types: &[TypeInfo], store: usize) -> Result<Vec<Ty>, String> {
    let TypeKindInfo::Entity(info) = &types[store].kind else { return Ok(Vec::new()) };
    let mut found = vec![Ty::Named(store)];
    found.extend(info.tables.iter().map(|(_, held)| held.clone()));
    let entities = found.len();
    let mut next = 0;
    while next < found.len() {
        let of = found[next].clone();
        next += 1;
        let Some(id) = of.id() else { continue };
        let name = show_type(types, &of);
        // A type such as `data Nest<T>(Nest<T[]>? inner)` has no end.
        if found.iter().filter(|t| matches!(t, Ty::Generic(i, _) if *i == id)).count() > MAX_INSIDE {
            return Err(format!("`{name}` cannot be saved, because it holds larger and larger types"));
        }
        let info = &types[id];
        let fields: Vec<(String, Ty)> = match &info.kind {
            TypeKindInfo::Entity(_) => info.entity_fields(of.args()).into_iter().map(|f| (format!("{name}.{}", f.name), f.ty)).collect(),
            TypeKindInfo::Data(fields) => info.filled(fields, of.args()).iter().map(|f| (format!("{name}.{}", f.name), f.ty.clone())).collect(),
            TypeKindInfo::Enum(variants) => {
                let part = |v: &String, f: &ParamInfo| (format!("{name}.{v}.{}", f.name), f.ty.clone());
                variants.iter().flat_map(|(v, fields)| info.filled(fields, of.args()).iter().map(|f| part(v, f)).collect::<Vec<_>>()).collect()
            }
            TypeKindInfo::Distinct(base) => vec![(name.clone(), base.clone())],
            TypeKindInfo::Trait(_) | TypeKindInfo::Collection => Vec::new(),
        };
        for (field, ty) in fields {
            let mut problem = None;
            ty.any(&mut |part| {
                match part {
                    Ty::Func { .. } => problem = Some("it holds a function".to_string()),
                    Ty::Errors(_) => problem = Some("a file could not tell which of several errors it holds".into()),
                    Ty::Pointer => problem = Some("a `Pointer` means nothing once the program has ended".into()),
                    Ty::Task(..) | Ty::Pipeline(..) | Ty::Scope | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Actor(_) | Ty::Shared(..) | Ty::Atomic | Ty::File => problem = Some("it belongs to the running program".into()),
                    Ty::Buffer(_) => problem = Some("a `Buffer` can change outside actions; `freeze` it and keep the list".into()),
                    Ty::Bytes => problem = Some("`Bytes` cannot be saved yet".into()),
                    Ty::Named(id) | Ty::Generic(id, _) => match &types[*id].kind {
                        TypeKindInfo::Collection => {}
                        _ if COLLECTIONS.iter().any(|(name, ..)| *name == types[*id].name) => {
                            problem = Some(format!("the library has a type named `{}` too, and a file knows types only by name", types[*id].name));
                        }
                        TypeKindInfo::Trait(_) => problem = Some(format!("`{}` can be any type", show_type(types, part))),
                        TypeKindInfo::Entity(info) if info.is_store => problem = Some("it holds a store".into()),
                        TypeKindInfo::Entity(_) if !found[1..entities].contains(part) => {
                            problem = Some(format!("`{}` is in no table of `{}`", show_type(types, part), types[store].name));
                        }
                        _ if !found.contains(part) => found.push(part.clone()),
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
        let name = show_type(types, id);
        if found[..i].iter().any(|other| show_type(types, other) == name) {
            return Err(format!("two types named `{name}` cannot be saved together"));
        }
    }
    let mut groups = vec![found[..entities].iter().map(|ty| show_type(types, ty)).collect::<Vec<_>>()];
    for id in found[..entities].iter().filter_map(Ty::id) {
        if let TypeKindInfo::Entity(info) = &types[id].kind {
            groups.push(info.fields.iter().map(|f| f.name.clone()).collect());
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
pub(crate) fn describe_types(types: &[TypeInfo], saved: &[Ty]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    for ty in saved {
        let Some(id) = ty.id() else { continue };
        let (name, info) = (&show_type(types, ty), &types[id]);
        let param = |start: &str, p: &ParamInfo| (format!("{start}.{}: {}", p.name, show_type(types, &p.ty)), p.has_default || p.ty.is_optional());
        match &info.kind {
            TypeKindInfo::Entity(entity) => {
                out.push((format!("entity {name}"), true));
                for (i, field) in info.entity_fields(ty.args()).iter().enumerate() {
                    let has_default = entity.header.get(i).is_none_or(|p| p.has_default || p.ty.is_optional());
                    out.push((format!("{name}.{}: {}", field.name, show_type(types, &field.ty)), has_default));
                }
            }
            TypeKindInfo::Data(fields) => {
                out.push((format!("data {name}"), true));
                out.extend(info.filled(fields, ty.args()).iter().map(|f| param(name, f)));
            }
            TypeKindInfo::Enum(variants) => {
                out.push((format!("enum {name}"), true));
                for (variant, fields) in variants {
                    out.push((format!("{name}.{variant}"), true));
                    out.extend(info.filled(fields, ty.args()).iter().map(|f| param(&format!("{name}.{variant}"), f)));
                }
            }
            TypeKindInfo::Distinct(base) => out.push((format!("distinct {name}: {}", show_type(types, base)), true)),
            TypeKindInfo::Trait(_) | TypeKindInfo::Collection => {}
        }
    }
    out
}
