//! `json.encode` and `json.decode`.

use crate::image::Image;
use crate::check::{BIT_SET, BI_MAP, GRID, MULTI_MAP, HASH_MAP, HASH_SET, SORTED_MAP, TypeKindInfo};
use crate::types::Ty;
use crate::decimal::Decimal;
use crate::value::{Entity, Table, Value, parse_date, parts, show_date, sized_range};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub(crate) enum Json {
    Null,
    Bool(bool),
    /// Kept as written, so that nothing is rounded.
    Number(String),
    Text(String),
    List(Vec<Json>),
    Object(Vec<(String, Json)>),
}

const MAX_DEPTH: usize = 200;
const MAX_STORED_DEPTH: usize = 5000;

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 32 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The entities that links in a store's file can lead to, by type and `id`.
pub(crate) type Links<'a> = HashMap<(usize, u64), Rc<Entity<'a>>>;

/// Writes a value as JSON, or says which kind of value has no JSON form.
pub(crate) fn encode(program: &Image, value: &Value) -> Result<String, String> {
    write(program, value, None)
}

/// Writes a value for a store's file, where an entity is written as its `id`.
pub(crate) fn encode_stored(program: &Image, value: &Value) -> Result<String, String> {
    write(program, value, Some(0))
}

/// `stored` is how deep this is inside a stored value.
fn write(program: &Image, value: &Value, stored: Option<usize>) -> Result<String, String> {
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
        Value::Duration(micros) => quote(&crate::time::write_duration(*micros)),
        Value::Instant(micros) => quote(&crate::time::show_instant(*micros)),
        Value::Str(text) => quote(text),
        Value::Char(c) => quote(&c.to_string()),
        Value::List(items) | Value::Tuple(items) => format!("[{}]", all(items)?),
        Value::Map(map) if map.entries().all(|(k, _)| matches!(k, Value::Str(_))) => {
            let mut written = Vec::new();
            for (key, value) in map.entries() {
                written.push(format!("{}:{}", write(program, key, stored)?, write(program, value, stored)?));
            }
            format!("{{{}}}", written.join(","))
        }
        Value::Map(map) => {
            let mut written = Vec::new();
            for (key, value) in map.entries() {
                written.push(format!("[{},{}]", write(program, key, stored)?, write(program, value, stored)?));
            }
            format!("[{}]", written.join(","))
        }
        Value::Ordered(GRID, items) => {
            let rows: Result<Vec<String>, String> = crate::value::grid_rows(items).into_iter().map(|row| Ok(format!("[{}]", all(row)?))).collect();
            format!("[{}]", rows?.join(","))
        }
        Value::Ordered(MULTI_MAP, items) => write(program, &items[0], stored)?,
        Value::Ordered(kind @ (SORTED_MAP | BI_MAP), items) => {
            let map = Table::of(crate::value::in_order(*kind, items).iter().filter_map(|v| if let Value::Entry(e) = v { Some((**e).clone()) } else { None }));
            write(program, &Value::Map(Arc::new(map)), stored)?
        }
        Value::Ordered(kind, items) => format!("[{}]", all(&crate::value::in_order(*kind, items))?),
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
        Value::Sequence(..) => return Err("an `Iterate`".into()),
        Value::Buffer(_) => return Err("a `Buffer`".into()),
        Value::Range(_) => return Err("a range".into()),
        Value::Scope(_) | Value::Task(_) | Value::Pipeline(_) | Value::Sender(_) | Value::Receiver(_) | Value::Mutex(_) | Value::Actor(_) | Value::Shared(_) | Value::Atomic(_) | Value::File(_) | Value::Cell(_) | Value::Place(_) => return Err("a part of a running program".into()),
    })
}

fn object<'n>(program: &Image, names: impl Iterator<Item = &'n str>, fields: &[Value], stored: Option<usize>) -> Result<String, String> {
    let mut written = Vec::new();
    for (name, value) in names.zip(fields) {
        written.push(format!("{}:{}", quote(name), write(program, value, stored)?));
    }
    Ok(format!("{{{}}}", written.join(",")))
}

/// Fills in a field that the text leaves out: `(type, variant, field)`.
pub(crate) type Defaults<'d, 'a> = &'d mut dyn FnMut(usize, Option<usize>, usize) -> Option<Value<'a>>;

/// Turns JSON into a value of the given type, or explains what does not fit.
pub(crate) fn build<'a>(program: &Image, json: &Json, ty: &Ty, links: Option<&Links<'a>>, defaults: Defaults<'_, 'a>) -> Result<Value<'a>, String> {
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
        (Ty::Duration, Json::Text(text)) => match crate::time::read_duration(text) {
            Some(micros) => Value::Duration(micros),
            None => return Err(format!("`{text}` is not a length of time such as PT90S")),
        },
        (Ty::Instant, Json::Text(text)) => match crate::time::read_instant(text) {
            Some(micros) => Value::Instant(micros),
            None => return Err(format!("`{text}` is not a moment such as 2027-01-15T09:30:00Z")),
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
        // The machine puts the elements in order afterwards, because a type can have an order of its own.
        (Ty::Generic(GRID, args), _) => {
            let Value::List(rows) = build(program, json, &Ty::List(Box::new(Ty::List(Box::new(args[0].clone())))), links, defaults)? else { return wrong("a list of rows") };
            let length = |row: &Value| if let Value::List(row) = row { row.len() } else { 0 };
            let columns = rows.first().map_or(0, length);
            if rows.iter().any(|row| length(row) != columns) {
                return Err("the rows of a `Grid` have the same length".into());
            }
            let mut out = vec![Value::Int(rows.len() as i64), Value::Int(columns as i64)];
            out.extend(rows.iter().flat_map(|row| if let Value::List(row) = row { row.to_vec() } else { Vec::new() }));
            Value::Ordered(GRID, parts(out))
        }
        (Ty::Generic(MULTI_MAP, args), _) => {
            let lists = Ty::Map(Box::new(args[0].clone()), Box::new(Ty::List(Box::new(args[1].clone()))));
            let Value::Map(map) = build(program, json, &lists, links, defaults)? else { return wrong("an object") };
            crate::value::stored_as(MULTI_MAP, crate::value::entries_of_lists(&map))
        }
        (Ty::Named(BIT_SET), _) => {
            let Value::List(items) = build(program, json, &Ty::List(Box::new(Ty::Int)), links, defaults)? else { return wrong("a list") };
            if items.iter().any(|v| !matches!(v, Value::Int(n) if (0..=crate::value::MOST_BITS).contains(n))) {
                return Err(format!("a `BitSet` holds numbers from 0 to {}", crate::value::MOST_BITS));
            }
            crate::value::stored_as(BIT_SET, items.to_vec())
        }
        (Ty::Generic(id @ (HASH_MAP | SORTED_MAP | BI_MAP), args), _) => {
            match (*id, build(program, json, &Ty::Map(Box::new(args[0].clone()), Box::new(args[1].clone())), links, defaults)?) {
                (kind @ (SORTED_MAP | BI_MAP), Value::Map(map)) => crate::value::stored_as(kind, map.entries().map(|e| Value::Entry(Arc::new(e.clone()))).collect()),
                (_, map) => map,
            }
        }
        (Ty::Generic(id, args), _) if crate::check::collection_name(*id).is_some() => {
            match (*id, build(program, json, &Ty::List(Box::new(args[0].clone())), links, defaults)?) {
                (HASH_SET, Value::List(items)) => Value::set(items.iter().cloned()),
                (id, Value::List(items)) => crate::value::stored_as(id, items.to_vec()),
                (_, other) => other,
            }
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
            Value::Map(Arc::new(map))
        }
        // Without entries, both ways of writing a map look like this.
        (Ty::Map(..), Json::Object(entries)) if entries.is_empty() => Value::Map(Arc::default()),
        (Ty::Map(key, value), Json::List(items)) => {
            let mut map = Table::default();
            for item in items {
                let Json::List(pair) = item else { return Err("expected a key and a value".into()) };
                let [k, v] = pair.as_slice() else { return Err("expected a key and a value".into()) };
                map.set(build(program, k, key, links, defaults)?, build(program, v, value, links, defaults)?);
            }
            Value::Map(Arc::new(map))
        }
        (Ty::Float, Json::Text(text)) if links.is_some() => Value::Float(text.parse().map_err(|_| format!("`{text}` is not a number"))?),
        (Ty::Entry(key, value), Json::List(pair)) if pair.len() == 2 => {
            Value::Entry(Arc::new((build(program, &pair[0], key, links, defaults)?, build(program, &pair[1], value, links, defaults)?)))
        }
        (Ty::Id(ty, _), Json::Number(text)) if links.is_some() => Value::Id(*ty, text.parse().map_err(|_| "this `id` is not valid")?),
        (Ty::Named(id) | Ty::Generic(id, _), _) => match (&program.types[*id].kind, json) {
            (TypeKindInfo::Distinct(base), _) => Value::Distinct(*id, Arc::new(build(program, json, base, links, defaults)?)),
            (TypeKindInfo::Data(fields), Json::Object(entries)) => {
                Value::Data(*id, parts(build_fields(program, *id, None, &program.types[*id].filled(fields, ty.args()), entries, links, defaults)?))
            }
            (TypeKindInfo::Enum(variants), Json::Text(name)) => match variants.iter().position(|(n, f)| n == name && f.is_empty()) {
                Some(i) => Value::Enum(*id, i, Arc::default()),
                None => return Err(format!("`{}` has no variant `{name}`", program.types[*id].name)),
            },
            (TypeKindInfo::Enum(variants), Json::Object(entries)) => {
                let [(name, Json::Object(entries))] = entries.as_slice() else {
                    return wrong(&format!("a `{}`", program.types[*id].name));
                };
                let Some(i) = variants.iter().position(|(n, _)| n == name) else {
                    return Err(format!("`{}` has no variant `{name}`", program.types[*id].name));
                };
                Value::Enum(*id, i, parts(build_fields(program, *id, Some(i), &program.types[*id].filled(&variants[i].1, ty.args()), entries, links, defaults)?))
            }
            (TypeKindInfo::Entity(_), Json::Number(text)) if links.is_some() => {
                let found = text.parse().ok().and_then(|n| links?.get(&(*id, n)));
                match found {
                    Some(entity) => Value::Entity(entity.clone()),
                    None => return Err(format!("there is no `{}` with `id` {text}", program.types[*id].name)),
                }
            }
            (TypeKindInfo::Entity(_) | TypeKindInfo::Trait(_) | TypeKindInfo::Collection, _) => {
                return Err(format!("`{}` cannot be read from JSON", program.types[*id].name));
            }
            _ => return wrong(&format!("a `{}`", program.types[*id].name)),
        },
        (Ty::Int | Ty::Sized(_) | Ty::Float, _) => return wrong("a number"),
        (Ty::Bool, _) => return wrong("true or false"),
        (Ty::Str | Ty::Char | Ty::Decimal | Ty::Date | Ty::Duration | Ty::Instant, _) => return wrong("text"),
        (Ty::List(_) | Ty::Set(_) | Ty::Tuple(_), _) => return wrong("a list"),
        (Ty::Map(..), _) => return wrong("an object"),
        _ => return Err("this type cannot be read from JSON".into()),
    })
}

fn build_fields<'a>(
    program: &Image,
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

fn describe(json: &Json) -> &'static str {
    match json {
        Json::Null => "null",
        Json::Bool(_) => "true or false",
        Json::Number(_) => "a number",
        Json::Text(_) => "text",
        Json::List(_) => "a list",
        Json::Object(_) => "an object",
    }
}

pub(crate) fn parse(text: &str) -> Result<Json, String> {
    parse_to(text, MAX_DEPTH)
}

/// Reads what `encode_stored` wrote.
pub(crate) fn parse_stored(text: &str) -> Result<Json, String> {
    // A variant with fields takes two levels.
    parse_to(text, 3 * MAX_STORED_DEPTH)
}

fn parse_to(text: &str, max_depth: usize) -> Result<Json, String> {
    let mut reader = Reader { text, pos: 0, depth: 0, max_depth };
    let value = reader.value()?;
    reader.space();
    if reader.pos < text.len() {
        return Err(reader.problem("there is more text after the end"));
    }
    Ok(value)
}

struct Reader<'t> {
    text: &'t str,
    pos: usize,
    depth: usize,
    max_depth: usize,
}

impl Reader<'_> {
    fn problem(&self, what: &str) -> String {
        format!("{what} (line {})", self.text[..self.pos].matches('\n').count() + 1)
    }
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }
    fn space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.pos += 1;
        }
    }
    fn eat(&mut self, part: &str) -> bool {
        let found = self.text[self.pos..].starts_with(part);
        if found {
            self.pos += part.len();
        }
        found
    }

    fn value(&mut self) -> Result<Json, String> {
        self.space();
        match self.peek() {
            Some('"') => self.string().map(Json::Text),
            Some('[' | '{') if self.depth >= self.max_depth => Err(self.problem("this is nested too deeply")),
            Some('[') => {
                self.pos += 1;
                self.depth += 1;
                let mut items = Vec::new();
                self.space();
                if !self.eat("]") {
                    loop {
                        items.push(self.value()?);
                        self.space();
                        if self.eat("]") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(self.problem("expected `,` or `]`"));
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::List(items))
            }
            Some('{') => {
                self.pos += 1;
                self.depth += 1;
                let mut entries = Vec::new();
                self.space();
                if !self.eat("}") {
                    loop {
                        self.space();
                        if self.peek() != Some('"') {
                            return Err(self.problem("expected a name in quotes"));
                        }
                        let name = self.string()?;
                        self.space();
                        if !self.eat(":") {
                            return Err(self.problem("expected `:`"));
                        }
                        entries.push((name, self.value()?));
                        self.space();
                        if self.eat("}") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(self.problem("expected `,` or `}`"));
                        }
                    }
                }
                self.depth -= 1;
                Ok(Json::Object(entries))
            }
            Some('-' | '0'..='9') => self.number(),
            _ if self.eat("true") => Ok(Json::Bool(true)),
            _ if self.eat("false") => Ok(Json::Bool(false)),
            _ if self.eat("null") => Ok(Json::Null),
            _ => Err(self.problem("expected a value")),
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.pos;
        while matches!(self.peek(), Some('0'..='9')) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        self.eat("-");
        let leading_zero = self.peek() == Some('0');
        let whole = self.pos;
        let mut good = self.digits() && !(leading_zero && self.pos > whole + 1);
        if self.eat(".") {
            good &= self.digits();
        }
        if self.eat("e") || self.eat("E") {
            let _ = self.eat("+") || self.eat("-");
            good &= self.digits();
        }
        if good { Ok(Json::Number(self.text[start..self.pos].into())) } else { Err(self.problem("this number is not valid")) }
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else { return Err(self.problem("this text has no closing quote")) };
            self.pos += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(c) = self.peek() else { continue };
                    self.pos += c.len_utf8();
                    out.push(match c {
                        '"' | '\\' | '/' => c,
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'u' => self.unicode()?,
                        _ => return Err(self.problem("unknown escape")),
                    });
                }
                c if (c as u32) < 32 => return Err(self.problem("a line break or control character inside text")),
                c => out.push(c),
            }
        }
    }

    fn unicode(&mut self) -> Result<char, String> {
        let high = self.hex()?;
        let code = if (0xD800..0xDC00).contains(&high) && self.eat("\\u") {
            let low = self.hex()?;
            if !(0xDC00..0xE000).contains(&low) {
                return Err(self.problem("unknown character"));
            }
            0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
        } else {
            high
        };
        char::from_u32(code).ok_or_else(|| self.problem("unknown character"))
    }

    fn hex(&mut self) -> Result<u32, String> {
        let digits = self.text.get(self.pos..self.pos + 4).filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(digits) = digits else { return Err(self.problem("expected four hexadecimal digits")) };
        self.pos += 4;
        u32::from_str_radix(digits, 16).map_err(|e| e.to_string())
    }
}
