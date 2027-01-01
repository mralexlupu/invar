//! `json.encode` and `json.decode`.

use crate::check::{Program, TypeKindInfo};
use crate::types::Ty;
use crate::decimal::Decimal;
use crate::dates::{parse_date, show_date};
pub(crate) use crate::json_text::{Json, parse, parse_stored};
use crate::json_text::{MAX_STORED_DEPTH, describe, quote};
use crate::value::{Entity, Table, Value, parts, sized_range};
use std::collections::HashMap;
use std::rc::Rc;

/// The entities that links in a store's file can lead to, by type and `id`.
pub(crate) type Links<'a> = HashMap<(usize, u64), Rc<Entity<'a>>>;

/// Writes a value as JSON, or says which kind of value has no JSON form.
pub(crate) fn encode(program: &Program, value: &Value) -> Result<String, String> {
    write(program, value, None)
}

/// Writes a value for a store's file, where an entity is written as its `id`.
pub(crate) fn encode_stored(program: &Program, value: &Value) -> Result<String, String> {
    write(program, value, Some(0))
}

/// `stored` is how deep this is inside a stored value.
fn write(program: &Program, value: &Value, stored: Option<usize>) -> Result<String, String> {
    if stored.is_some_and(|depth| depth > MAX_STORED_DEPTH) {
        return Err("a value with this many levels".into());
    }
    let stored = stored.map(|depth| depth + 1);
    let all = |items: &[Value]| -> Result<String, String> {
        Ok(items.iter().map(|v| write(program, v, stored)).collect::<Result<Vec<_>, _>>()?.join(","))
    };
    Ok(match value {
        Value::Void | Value::None => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Sized(_, n) => n.to_string(),
        Value::Float(n) if n.is_finite() => format!("{n:?}"),
        Value::Float(n) if stored.is_some() => quote(&n.to_string()),
        Value::Float(_) => return Err("a number that is not finite".into()),
        // As text, because many programs read JSON numbers inexactly.
        Value::Decimal(n) => quote(&n.to_string()),
        Value::Date(days) => quote(&show_date(*days)),
        Value::Str(text) => quote(text),
        Value::Char(c) => quote(&c.to_string()),
        Value::List(items) | Value::Tuple(items) => format!("[{}]", all(items)?),
        Value::Map(map) if map.entries.iter().all(|(k, _)| matches!(k, Value::Str(_))) => {
            let mut written = Vec::new();
            for (key, value) in &map.entries {
                written.push(format!("{}:{}", write(program, key, stored)?, write(program, value, stored)?));
            }
            format!("{{{}}}", written.join(","))
        }
        Value::Map(map) => {
            let mut written = Vec::new();
            for (key, value) in &map.entries {
                written.push(format!("[{},{}]", write(program, key, stored)?, write(program, value, stored)?));
            }
            format!("[{}]", written.join(","))
        }
        Value::Set(items) => {
            let written: Result<Vec<_>, _> = items.keys().map(|v| write(program, v, stored)).collect();
            format!("[{}]", written?.join(","))
        }
        Value::Entry(entry) => format!("[{},{}]", write(program, &entry.0, stored)?, write(program, &entry.1, stored)?),
        Value::Distinct(_, inner) => write(program, inner, stored)?,
        Value::Data(id, fields) => match &program.types[*id].kind {
            TypeKindInfo::Data(names) => object(program, names.iter().map(|n| n.name.as_str()), fields, stored)?,
            _ => return Err("this value".into()),
        },
        Value::Enum(id, variant, fields) => match &program.types[*id].kind {
            TypeKindInfo::Enum(variants) => {
                let (name, names) = &variants[*variant];
                if names.is_empty() {
                    quote(name)
                } else {
                    format!("{{{}:{}}}", quote(name), object(program, names.iter().map(|n| n.name.as_str()), fields, stored)?)
                }
            }
            _ => return Err("this value".into()),
        },
        Value::Entity(entity) if stored.is_some() => entity.id.to_string(),
        Value::Id(_, id) if stored.is_some() => id.to_string(),
        Value::Entity(_) | Value::Id(..) => return Err("an entity".into()),
        Value::Func(_) => return Err("a function".into()),
        Value::Pointer(_) => return Err("a pointer".into()),
        Value::Bytes(_) => return Err("`Bytes`".into()),
        Value::Buffer(_) => return Err("a `Buffer`".into()),
        Value::Range(_) => return Err("a range".into()),
        Value::Scope(_) | Value::Task(_) | Value::Sender(_) | Value::Receiver(_) | Value::Mutex(_) | Value::Atomic(_) | Value::File(_) => return Err("a part of a running program".into()),
    })
}

fn object<'n>(program: &Program, names: impl Iterator<Item = &'n str>, fields: &[Value], stored: Option<usize>) -> Result<String, String> {
    let mut written = Vec::new();
    for (name, value) in names.zip(fields) {
        written.push(format!("{}:{}", quote(name), write(program, value, stored)?));
    }
    Ok(format!("{{{}}}", written.join(",")))
}

/// Fills in a field that the text leaves out: `(type, variant, field)`.
pub(crate) type Defaults<'d, 'a> = &'d mut dyn FnMut(usize, Option<usize>, usize) -> Option<Value<'a>>;

/// Turns JSON into a value of the given type, or explains what does not fit.
pub(crate) fn build<'a>(program: &Program<'a>, json: &Json, ty: &Ty, links: Option<&Links<'a>>, defaults: Defaults<'_, 'a>) -> Result<Value<'a>, String> {
    let wrong = |what: &str| Err(format!("expected {what}, found {}", describe(json)));
    Ok(match (ty, json) {
        (Ty::Optional(_), Json::Null) => Value::None,
        (Ty::Optional(inner), _) => build(program, json, inner, links, defaults)?,
        (Ty::Bool, Json::Bool(b)) => Value::Bool(*b),
        (Ty::Int, Json::Number(text)) => match text.parse() {
            Ok(n) => Value::Int(n),
            Err(_) => return Err(format!("`{text}` is not an `Int`")),
        },
        (Ty::Sized(name), Json::Number(text)) => {
            let (low, high) = sized_range(name);
            match text.parse::<i128>() {
                Ok(n) if (low..=high).contains(&n) => Value::Sized(name, n),
                _ => return Err(format!("`{text}` does not fit in `{name}`")),
            }
        }
        (Ty::Float, Json::Number(text)) => Value::Float(text.parse().map_err(|_| format!("`{text}` is not a number"))?),
        (Ty::Decimal, Json::Number(text) | Json::Text(text)) => match Decimal::parse(text) {
            Some(n) => Value::Decimal(n),
            None => return Err(format!("`{text}` is not a `Decimal`")),
        },
        (Ty::Date, Json::Text(text)) => match parse_date(text) {
            Some(days) => Value::Date(days),
            None => return Err(format!("`{text}` is not a date such as 2027-01-15")),
        },
        (Ty::Str, Json::Text(text)) => Value::text(text.as_str()),
        (Ty::Char, Json::Text(text)) if text.chars().count() == 1 => Value::Char(text.chars().next().unwrap_or(' ')),
        (Ty::List(inner), Json::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                out.push(build(program, item, inner, links, defaults)?);
            }
            Value::list(out)
        }
        (Ty::Set(inner), Json::List(items)) => {
            let mut out = Vec::new();
            for item in items {
                out.push(build(program, item, inner, links, defaults)?);
            }
            Value::set(out)
        }
        (Ty::Tuple(types), Json::List(items)) if types.len() == items.len() => {
            let mut out = Vec::new();
            for (item, ty) in items.iter().zip(types) {
                out.push(build(program, item, ty, links, defaults)?);
            }
            Value::Tuple(parts(out))
        }
        (Ty::Map(key, value), Json::Object(entries)) if **key == Ty::Str => {
            let mut map = Table::default();
            for (name, json) in entries {
                map.set(Value::text(name.as_str()), build(program, json, value, links, defaults)?);
            }
            Value::Map(Rc::new(map))
        }
        // Without entries, both ways of writing a map look like this.
        (Ty::Map(..), Json::Object(entries)) if entries.is_empty() => Value::Map(Rc::default()),
        (Ty::Map(key, value), Json::List(items)) => {
            let mut map = Table::default();
            for item in items {
                let Json::List(pair) = item else { return Err("expected a key and a value".into()) };
                let [k, v] = pair.as_slice() else { return Err("expected a key and a value".into()) };
                map.set(build(program, k, key, links, defaults)?, build(program, v, value, links, defaults)?);
            }
            Value::Map(Rc::new(map))
        }
        (Ty::Float, Json::Text(text)) if links.is_some() => Value::Float(text.parse().map_err(|_| format!("`{text}` is not a number"))?),
        (Ty::Entry(key, value), Json::List(pair)) if pair.len() == 2 => {
            Value::Entry(Rc::new((build(program, &pair[0], key, links, defaults)?, build(program, &pair[1], value, links, defaults)?)))
        }
        (Ty::Id(ty), Json::Number(text)) if links.is_some() => Value::Id(*ty, text.parse().map_err(|_| "this `id` is not valid")?),
        (Ty::Named(id), _) => match (&program.types[*id].kind, json) {
            (TypeKindInfo::Distinct(base), _) => Value::Distinct(*id, Rc::new(build(program, json, base, links, defaults)?)),
            (TypeKindInfo::Data(fields), Json::Object(entries)) => {
                Value::Data(*id, parts(build_fields(program, *id, None, fields, entries, links, defaults)?))
            }
            (TypeKindInfo::Enum(variants), Json::Text(name)) => match variants.iter().position(|(n, f)| n == name && f.is_empty()) {
                Some(i) => Value::Enum(*id, i, Rc::default()),
                None => return Err(format!("`{}` has no variant `{name}`", program.types[*id].name)),
            },
            (TypeKindInfo::Enum(variants), Json::Object(entries)) => {
                let [(name, Json::Object(entries))] = entries.as_slice() else {
                    return wrong(&format!("a `{}`", program.types[*id].name));
                };
                let Some(i) = variants.iter().position(|(n, _)| n == name) else {
                    return Err(format!("`{}` has no variant `{name}`", program.types[*id].name));
                };
                Value::Enum(*id, i, parts(build_fields(program, *id, Some(i), &variants[i].1, entries, links, defaults)?))
            }
            (TypeKindInfo::Entity(_), Json::Number(text)) if links.is_some() => {
                let found = text.parse().ok().and_then(|n| links?.get(&(*id, n)));
                match found {
                    Some(entity) => Value::Entity(entity.clone()),
                    None => return Err(format!("there is no `{}` with `id` {text}", program.types[*id].name)),
                }
            }
            (TypeKindInfo::Entity(_) | TypeKindInfo::Trait(_), _) => {
                return Err(format!("`{}` cannot be read from JSON", program.types[*id].name));
            }
            _ => return wrong(&format!("a `{}`", program.types[*id].name)),
        },
        (Ty::Int | Ty::Sized(_) | Ty::Float, _) => return wrong("a number"),
        (Ty::Bool, _) => return wrong("true or false"),
        (Ty::Str | Ty::Char | Ty::Decimal | Ty::Date, _) => return wrong("text"),
        (Ty::List(_) | Ty::Set(_) | Ty::Tuple(_), _) => return wrong("a list"),
        (Ty::Map(..), _) => return wrong("an object"),
        _ => return Err("this type cannot be read from JSON".into()),
    })
}

fn build_fields<'a>(
    program: &Program<'a>,
    id: usize,
    variant: Option<usize>,
    fields: &[crate::check::ParamInfo],
    entries: &[(String, Json)],
    links: Option<&Links<'a>>,
    defaults: Defaults<'_, 'a>,
) -> Result<Vec<Value<'a>>, String> {
    let mut out = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        out.push(match entries.iter().find(|(name, _)| *name == field.name) {
            Some((_, json)) => build(program, json, &field.ty, links, defaults).map_err(|e| format!("in `{}`: {e}", field.name))?,
            None if field.has_default => defaults(id, variant, i).ok_or("a default value failed")?,
            None if field.ty.is_optional() => Value::None,
            None => return Err(format!("`{}` is missing", field.name)),
        });
    }
    Ok(out)
}
