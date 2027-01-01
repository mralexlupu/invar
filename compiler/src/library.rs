//! The functions of the standard library.

use crate::ast::BinaryOp;
use crate::decimal::Decimal;
use crate::diag::Span;
use crate::json;
use crate::check::{ORDER, RESULT, library};
use crate::run::{Stop, call_atomic, outside_buffer, Eval, Machine, TOO_MANY_DIGITS, arithmetic, crash, unsupported};
use crate::types::Ty;
use crate::value::*;
use sha2::Digest;
use std::cmp::Ordering;
use std::sync::Arc;

impl<'a> Machine<'a, '_> {
    /// Calls a library function. `ty` is its result type where the call was checked.
    pub fn call_library(&mut self, group: &str, name: &str, this: Value<'a>, args: Vec<Value<'a>>, ty: Option<&'a Ty>, span: Span) -> Eval<'a> {
        let all = if matches!(this, Value::Pipeline(_)) || name.starts_with("parallel_") || name == "retry" { args.clone() } else { Vec::new() };
        if let Some(result) = self.global_function(group, name, &args, span)? {
            return Ok(result);
        }
        if let ("Grid", Value::Ordered(_, items)) = (group, &this)
            && name != "iterate"
        {
            return self.grid_method(items.clone(), name, &args, span);
        }
        let mut args = args.into_iter();
        let (first, second) = (args.next().unwrap_or(Value::Void), args.next().unwrap_or(Value::Void));
        let missing = |name: &str| crash(span, format!("`{name}` is not in the library; this is a bug in Invar"));
        match (group, this) {
            ("Iterate", this) => self.sequence_method(&this, name, first, second, span),
            (_, this @ (Value::List(_) | Value::Set(_) | Value::Map(_) | Value::Range(_) | Value::Ordered(..))) if name == "iterate" => {
                let items = match this {
                    Value::Ordered(kind, items) => Value::list(in_order(kind, &items)),
                    Value::Set(set) => Value::list(set.keys().cloned().collect()),
                    Value::Map(map) => Value::list(map.entries().iter().map(|e| Value::Entry(Arc::new(e.clone()))).collect()),
                    items => items,
                };
                Ok(self.sequence(Sequence::Items, vec![items, Value::Int(0)]))
            }
            ("Ui", _) => self.call_ui(name, first, second, span),
            ("Global" | "Env" | "Fs" | "Hash" | "Json", _) => match (name, first, second) {
                ("print", Value::Str(text), _) => self.write(&text, span),
                ("args", ..) => Ok(Value::list(self.args.iter().map(|a| Value::text(a.as_str())).collect())),
                ("read_text", Value::Str(path), _) => match self.blocking({
                    let path = path.to_string();
                    move || std::fs::read_to_string(path)
                }) {
                    Ok(text) => Ok(Value::text(text)),
                    Err(error) => self.failure("IoError", format!("cannot read {path}: {error}")),
                },
                ("read_bytes", Value::Str(path), _) => match self.blocking({
                    let path = path.to_string();
                    move || std::fs::read(path)
                }) {
                    Ok(bytes) => Ok(Value::Bytes(bytes.into())),
                    Err(error) => self.failure("IoError", format!("cannot read {path}: {error}")),
                },
                ("open" | "create" | "append", Value::Str(path), _) => self.open_file(name, &path),
                ("walk", Value::Str(folder), _) => self.walk(&folder),
                ("sha256", Value::Bytes(bytes), _) => Ok(Value::Bytes(Arc::from(&sha2::Sha256::digest(&*bytes)[..]))),
                ("race" | "first_success", Value::List(works), _) => self.race(&works, name == "race", span),
                ("wait", Value::Duration(time), _) => self.wait_for(time, span),
                ("every", Value::Duration(pause), work) => self.every(pause, &work, span),
                ("within", Value::Duration(limit), work) => self.within(limit, &work, span),
                ("retry", work, Value::Int(times)) => match all.get(2) {
                    Some(Value::Duration(pause)) => self.retry(&work, times, *pause, span),
                    _ => self.retry(&work, times, 0, span),
                },
                ("broadcast", Value::Int(capacity), _) => self.make_broadcast(capacity, span),
                ("channel", Value::Int(capacity), _) => self.make_channel(capacity, span),
                ("write_text", Value::Str(path), Value::Str(text)) => match self.blocking({
                    let (path, text) = (path.to_string(), text.to_string());
                    move || std::fs::write(path, text)
                }) {
                    Ok(()) => Ok(Value::Void),
                    Err(error) => self.failure("IoError", format!("cannot write {path}: {error}")),
                },
                ("encode", value, _) => match json::encode(self.program, &value) {
                    Ok(text) => Ok(Value::text(text)),
                    Err(what) => crash(span, format!("{what} cannot be written as JSON")),
                },
                ("decode", Value::Str(text), _) => self.decode(&text, ty, span),
                _ => missing(name),
            },
            (_, Value::Str(text)) => text_method(&text, name, &first, &second, span)?.map_or_else(|| missing(name), Ok),
            (_, Value::Bytes(bytes)) => match name {
                "length" => Ok(Value::Int(bytes.len() as i64)),
                "hex" => Ok(Value::text(hex(&bytes))),
                _ => missing(name),
            },
            ("List", Value::List(items)) if name.starts_with("parallel_") => self.parallel_list(items, name, all, span),
            (_, source @ (Value::List(_) | Value::Receiver(_))) if name == "pipeline" => Ok(crate::run::Pipeline::from(source)),
            (_, Value::Pipeline(pipeline)) => self.call_pipeline(&pipeline, name, all, span),
            (_, Value::Task(task)) => self.call_task(&task, name, span),
            (_, Value::Receiver(end)) if matches!(name, "debounce" | "throttle") => self.filtered(&end, name, &first, span),
            (_, end @ (Value::Sender(_) | Value::Receiver(_))) => self.call_channel(&end, name, &first, span),
            (_, Value::File(file)) => self.call_file(&file, name, &first, span),
            (_, Value::Buffer(buffer)) if name == "sort_by" => {
                // `key` must not meet a borrowed buffer, in case it reads this one.
                let items = buffer.items.borrow().clone();
                if let Some(Value::List(sorted)) = self.list_method(items, name, first, second, ty, span)? {
                    *buffer.items.borrow_mut() = sorted;
                }
                Ok(Value::Void)
            }
            (_, Value::Buffer(buffer)) => call_buffer(&buffer, name, first, second, span),
            (_, Value::Shared(shared)) => self.call_shared(&shared, name, first, second, span),
            (_, Value::Actor(actor)) => self.call_actor(&actor, name, first, span),
            (_, Value::Mutex(lock)) => self.call_mutex(&lock, name, &first, span),
            (_, Value::Atomic(number)) => call_atomic(&number, name, &first, &second, span),
            (_, Value::Int(n)) if name == "to_float" => Ok(Value::Float(n as f64)),
            (_, Value::Sized(_, n)) if name == "to_float" => Ok(Value::Float(n as f64)),
            (_, Value::Int(n)) if name == "to_decimal" => Ok(Value::Decimal(Decimal::whole(n.into()))),
            (_, Value::Sized(_, n)) if name == "to_decimal" => Ok(Value::Decimal(Decimal::whole(n))),
            (_, Value::Decimal(n)) => decimal_method(n, name, &first, &second, span)?.map_or_else(|| missing(name), Ok),
            (_, Value::Duration(micros)) => match crate::time::UNITS.iter().find(|(unit, _)| name.strip_prefix("to_") == Some(unit)) {
                Some((_, size)) => Ok(Value::Int(micros / size)),
                None => missing(name),
            },
            (_, Value::Date(days)) => match (name, first) {
                ("year", _) => Ok(Value::Int(from_days(days).0)),
                ("month", _) => Ok(Value::Int(from_days(days).1)),
                ("day", _) => Ok(Value::Int(from_days(days).2)),
                ("plus_days", Value::Int(n)) => match days.checked_add(n).filter(|d| DAYS.contains(d)) {
                    Some(days) => Ok(Value::Date(days)),
                    None => crash(span, "this date is outside the years 1 to 9999"),
                },
                ("days_until", Value::Date(other)) => Ok(Value::Int(other - days)),
                _ => missing(name),
            },
            (_, Value::Range(range)) => match (name, first) {
                ("step", Value::Int(by)) if by < 1 => crash(span, format!("`step` needs a number of 1 or more, and this is {by}")),
                ("step", Value::Int(by)) => Ok(Value::Range(Arc::new(range.every(by)))),
                ("reverse", _) => Ok(Value::Range(Arc::new(range.reverse()))),
                _ => missing(name),
            },
            (_, Value::Ordered(kind, items)) => self.ordered_method(kind, items, name, first, second, span),
            (_, Value::Enum(RESULT, i, held)) => match name {
                "get" if i == 0 => Ok(held[0].clone()),
                "get" => Err(Stop::Fail(held[0].clone())),
                // `map` changes the value, and `map_error` the error.
                "map" | "map_error" if i == usize::from(name == "map_error") => {
                    let changed = self.call_value(&first, vec![held[0].clone()], span)?;
                    Ok(Value::Enum(RESULT, i, parts(vec![changed])))
                }
                "map" | "map_error" => Ok(Value::Enum(RESULT, i, held)),
                _ => missing(name),
            },
            (_, Value::Enum(ORDER, i, _)) => match (name, first) {
                ("then", other) => Ok(if i == 1 { other } else { order_value(i.cmp(&1)) }),
                ("reverse", _) => Ok(order_value(1.cmp(&i))),
                _ => missing(name),
            },
            (_, Value::Map(map)) if ["map_values", "filter", "merge", "update"].contains(&name) => self.map_method(map, name, first, second, span),
            (_, Value::Map(map)) => Ok(match name {
                "length" => Value::Int(map.entries().len() as i64),
                "is_empty" => Value::Bool(map.entries().is_empty()),
                "contains_key" => Value::Bool(map.get(&first).is_some()),
                "keys" => Value::list(map.entries().iter().map(|(k, _)| k.clone()).collect()),
                "values" => Value::list(map.entries().iter().map(|(_, v)| v.clone()).collect()),
                "entries" => Value::list(map.entries().iter().map(|e| Value::Entry(Arc::new(e.clone()))).collect()),
                "remove" => {
                    let mut map = map;
                    Arc::make_mut(&mut map).remove(&first);
                    Value::Map(map)
                }
                _ => return missing(name),
            }),
            (_, Value::Set(items)) if ["map", "filter", "any", "all"].contains(&name) => {
                let list = parts(items.keys().cloned().collect());
                match self.list_method(list, name, first, second, ty, span)? {
                    Some(Value::List(found)) => Ok(Value::set(found.iter().cloned())),
                    found => found.map_or_else(|| missing(name), Ok),
                }
            }
            (_, Value::Set(mut items)) => Ok(match (name, first) {
                ("length", _) => Value::Int(items.entries().len() as i64),
                ("is_empty", _) => Value::Bool(items.entries().is_empty()),
                ("contains", item) => Value::Bool(items.get(&item).is_some()),
                ("to_list", _) => Value::list(items.keys().cloned().collect()),
                ("remove", item) => {
                    Arc::make_mut(&mut items).remove(&item);
                    Value::Set(items)
                }
                ("intersect", Value::Set(other)) => {
                    Arc::make_mut(&mut items).retain(|item| other.get(item).is_some());
                    Value::Set(items)
                }
                ("is_subset_of", Value::Set(other)) => Value::Bool(items.keys().all(|item| other.get(item).is_some())),
                _ => return missing(name),
            }),
            (_, Value::List(items)) => self.list_method(items, name, first, second, ty, span)?.map_or_else(|| missing(name), Ok),
            _ => missing(name),
        }
    }

    /// The order of two values of a type with `Ord`. It is never unclear, unlike that of two `Float`s with `<`.
    pub fn order_of(&mut self, a: &Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a, Ordering> {
        let (id, x, y) = match (a, b) {
            (Value::Tuple(x), Value::Tuple(y)) => (None, x, y),
            (Value::Data(id, x), Value::Data(_, y)) => (Some(*id), x, y),
            (Value::Enum(id, _, x), Value::Enum(_, _, y)) => (Some(*id), x, y),
            (Value::Distinct(id, x), Value::Distinct(_, y)) => {
                return if self.orders.contains_key(id) { self.written_order(*id, a, b, span) } else { self.order_of(x, y, span) };
            }
            _ => return Ok(total_order(a, b)),
        };
        self.guard_stack(span)?;
        if let Some(id) = id.filter(|id| self.orders.contains_key(id)) {
            return self.written_order(id, a, b, span);
        }
        if let (Value::Enum(_, i, _), Value::Enum(_, j, _)) = (a, b)
            && i != j
        {
            return Ok(i.cmp(j));
        }
        for (x, y) in x.iter().zip(y.iter()) {
            let order = self.order_of(x, y, span)?;
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(Ordering::Equal)
    }

    /// What the type's own `compare` says.
    fn written_order(&mut self, id: usize, a: &Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a, Ordering> {
        let function = self.orders[&id];
        match self.call_declared(function, Some(a.clone()), vec![b.clone()], span)? {
            Value::Enum(ORDER, i, _) => Ok(i.cmp(&1)),
            _ => unsupported(span, "this order"),
        }
    }

    /// Sorts by the first value of each pair. Equal ones stay in the order they had, in both directions.
    pub fn sort_keyed(&mut self, mut keyed: Vec<(Value<'a>, Value<'a>)>, descending: bool, span: Span) -> Eval<'a, Vec<Value<'a>>> {
        let turn = |order: Ordering| if descending { order.reverse() } else { order };
        let is_simple = !keyed.iter().any(|(key, _)| matches!(key, Value::Tuple(_) | Value::Data(..) | Value::Enum(..) | Value::Distinct(..)));
        if is_simple {
            keyed.sort_by(|(a, _), (b, _)| turn(total_order(a, b)));
        } else {
            keyed = merge_sort(keyed, &mut |(a, _), (b, _)| self.order_of(a, b, span).map(turn))?;
        }
        Ok(keyed.into_iter().map(|(_, item)| item).collect())
    }

    /// Functions such as `max(a, b)` that belong to no value.
    fn global_function(&mut self, group: &str, name: &str, args: &[Value<'a>], span: Span) -> Eval<'a, Option<Value<'a>>> {
        if group != "Global" {
            return Ok(None);
        }
        let length = |count: i64| match usize::try_from(count) {
            Ok(count) => Ok(count),
            Err(_) => crash(span, format!("`{name}` needs a count of 0 or more, and this is {count}")),
        };
        let too_large = || crash(span, "there is not enough memory for a list of this length");
        Ok(Some(match (name, args) {
            ("min", [a, b]) => if self.order_of(b, a, span)?.is_lt() { b } else { a }.clone(),
            ("max", [a, b]) => if self.order_of(b, a, span)?.is_gt() { b } else { a }.clone(),
            ("attempt", [work]) => match self.call_value(work, Vec::new(), span) {
                Ok(value) => result_value(0, value),
                Err(Stop::Fail(error)) => result_value(1, error),
                Err(stop) => return Err(stop),
            },
            ("iterate", [start, next]) => self.sequence(Sequence::Repeat, vec![start.clone(), next.clone(), Value::Bool(false)]),
            ("unfold", [start, step]) => self.sequence(Sequence::Unfold, vec![start.clone(), step.clone()]),
            ("compare", [a, b]) => order_value(self.order_of(a, b, span)?),
            ("clamp", [value, low, high]) => {
                if self.order_of(low, high, span)?.is_gt() {
                    return crash(span, format!("`clamp` needs `low` to be at most `high`, and these are {} and {}", self.show(low), self.show(high)));
                }
                if self.order_of(value, low, span)?.is_lt() { low } else if self.order_of(value, high, span)?.is_gt() { high } else { value }.clone()
            }
            ("abs", [Value::Float(n)]) => Value::Float(n.abs()),
            ("sign", [Value::Float(n)]) => Value::Float(if *n == 0.0 || n.is_nan() { *n } else { n.signum() }),
            ("abs", [n]) => {
                let zero = zero_like(n);
                if total_order(n, &zero).is_lt() { arithmetic(BinaryOp::Sub, zero, n, span)? } else { n.clone() }
            }
            ("sign", [n]) => {
                let sign = total_order(n, &zero_like(n)) as i64;
                match n {
                    Value::Sized(kind, _) => Value::Sized(kind, sign.into()),
                    Value::Decimal(_) => Value::Decimal(Decimal::whole(sign.into())),
                    _ => Value::Int(sign),
                }
            }
            ("repeat", [item, Value::Int(count)]) => {
                let count = length(*count)?;
                let mut out = Vec::new();
                if out.try_reserve_exact(count).is_err() {
                    return too_large();
                }
                out.resize(count, item.clone());
                Value::list(out)
            }
            ("generate", [Value::Int(count), make]) => {
                let mut out = Vec::new();
                for i in 0..length(*count)? {
                    out.push(self.call_value(make, vec![Value::Int(i as i64)], span)?);
                }
                Value::list(out)
            }
            _ => return Ok(None),
        }))
    }

    pub fn map_method(&mut self, map: Arc<Table<'a>>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        let mut out = Table::default();
        match (name, first) {
            ("map_values", change) => {
                for (key, value) in map.entries() {
                    out.set(key.clone(), self.call_value(&change, vec![value.clone()], span)?);
                }
            }
            ("filter", keep) => {
                for (key, value) in map.entries() {
                    if self.call_value(&keep, vec![key.clone(), value.clone()], span)?.is_true() {
                        out.set(key.clone(), value.clone());
                    }
                }
            }
            ("merge", Value::Map(other)) => {
                out = (*map).clone();
                for (key, theirs) in other.entries() {
                    let value = match map.get(key) {
                        Some(ours) => self.call_value(&second, vec![ours.clone(), theirs.clone()], span)?,
                        None => theirs.clone(),
                    };
                    out.set(key.clone(), value);
                }
            }
            ("update", key) => {
                let old = map.get(&key).cloned().unwrap_or(Value::None);
                let new = self.call_value(&second, vec![old], span)?;
                out = (*map).clone();
                out.set(key, new);
            }
            _ => return unsupported(span, "this"),
        }
        Ok(Value::Map(Arc::new(out)))
    }

    fn list_method(&mut self, mut items: Arc<Parts<'a>>, name: &str, arg: Value<'a>, second: Value<'a>, ty: Option<&'a Ty>, span: Span) -> Eval<'a, Option<Value<'a>>> {
        let mut call = |item: &Value<'a>| self.call_value(&arg, vec![item.clone()], span);
        let mut chosen = Vec::new();
        Ok(Some(match name {
            "length" => Value::Int(items.len() as i64),
            "is_empty" => Value::Bool(items.is_empty()),
            "first" => items.first().cloned().unwrap_or(Value::None),
            "last" => items.last().cloned().unwrap_or(Value::None),
            "contains" => Value::Bool(items.contains(&arg)),
            "get" => {
                let Value::Int(i) = arg else { return Ok(None) };
                usize::try_from(i).ok().and_then(|i| items.get(i).cloned()).unwrap_or(Value::None)
            }
            "take" | "drop" => {
                let Value::Int(count) = arg else { return Ok(None) };
                let Ok(count) = usize::try_from(count) else {
                    return crash(span, format!("`{name}` needs a count of 0 or more, and this is {count}"));
                };
                let (start, rest) = items.split_at(count.min(items.len()));
                Value::list(if name == "take" { start } else { rest }.to_vec())
            }
            "to_set" => Value::set(items.iter().cloned()),
            "reverse" => {
                Arc::make_mut(&mut items).reverse();
                Value::List(items)
            }
            "remove_at" => {
                let Value::Int(i) = arg else { return Ok(None) };
                match usize::try_from(i).ok().filter(|i| *i < items.len()) {
                    Some(i) => Arc::make_mut(&mut items).remove(i),
                    None => return crash(span, format!("there is no element {i}; the list has {}, counted from 0", items.len())),
                };
                Value::List(items)
            }
            "enumerate" => {
                let pair = |(i, v): (usize, &Value<'a>)| Value::Tuple(parts(vec![Value::Int(i as i64), v.clone()]));
                Value::list(items.iter().enumerate().map(pair).collect())
            }
            "map" => {
                for item in items.iter() {
                    chosen.push(call(item)?);
                }
                Value::list(chosen)
            }
            "flat_map" => {
                for item in items.iter() {
                    let Value::List(more) = call(item)? else { return Ok(None) };
                    chosen.extend(more.iter().cloned());
                }
                Value::list(chosen)
            }
            "zip" => {
                let Value::List(other) = &arg else { return Ok(None) };
                let pair = |(a, b): (&Value<'a>, &Value<'a>)| Value::Tuple(parts(vec![a.clone(), b.clone()]));
                Value::list(items.iter().zip(other.iter()).map(pair).collect())
            }
            "min_by" | "max_by" => {
                let better = if name == "min_by" { Ordering::Less } else { Ordering::Greater };
                let mut best: Option<(Value<'a>, &Value<'a>)> = None;
                for item in items.iter() {
                    let key = self.call_value(&arg, vec![item.clone()], span)?;
                    let is_better = match &best {
                        Some((k, _)) => self.order_of(&key, k, span)? == better,
                        None => true,
                    };
                    if is_better {
                        best = Some((key, item));
                    }
                }
                best.map_or(Value::None, |(_, item)| item.clone())
            }
            "count" => {
                let mut count = 0;
                for item in items.iter() {
                    count += i64::from(call(item)?.is_true());
                }
                Value::Int(count)
            }
            "fold" => {
                let mut result = arg;
                for item in items.iter() {
                    result = self.call_value(&second, vec![result, item.clone()], span)?;
                }
                result
            }
            "reduce" => {
                let Some(mut result) = items.first().cloned() else { return Ok(Some(Value::None)) };
                for item in items.iter().skip(1) {
                    result = self.call_value(&arg, vec![result, item.clone()], span)?;
                }
                result
            }
            "running_fold" => {
                let mut result = arg;
                for item in items.iter() {
                    result = self.call_value(&second, vec![result, item.clone()], span)?;
                    chosen.push(result.clone());
                }
                Value::list(chosen)
            }
            "sum_by" => {
                let mut total = ty.and_then(Value::default_of).unwrap_or(Value::Int(0));
                for item in items.iter() {
                    let value = call(item)?;
                    total = arithmetic(BinaryOp::Add, total, &value, span)?;
                }
                total
            }
            "filter_map" => {
                for item in items.iter() {
                    let value = call(item)?;
                    if !value.is_none() {
                        chosen.push(value);
                    }
                }
                Value::list(chosen)
            }
            "flatten" => {
                for item in items.iter() {
                    let Value::List(more) = item else { return Ok(None) };
                    chosen.extend(more.iter().cloned());
                }
                Value::list(chosen)
            }
            "unzip" => {
                let mut rest = Vec::new();
                for item in items.iter() {
                    let Value::Tuple(pair) = item else { return Ok(None) };
                    chosen.push(pair[0].clone());
                    rest.push(pair[1].clone());
                }
                Value::Tuple(parts(vec![Value::list(chosen), Value::list(rest)]))
            }
            "to_map" => {
                let mut map = Table::default();
                for item in items.iter() {
                    let Value::Tuple(pair) = item else { return Ok(None) };
                    map.set(pair[0].clone(), pair[1].clone());
                }
                Value::Map(Arc::new(map))
            }
            "insert_at" => {
                let Value::Int(i) = arg else { return Ok(None) };
                match usize::try_from(i).ok().filter(|i| *i <= items.len()) {
                    Some(i) => Arc::make_mut(&mut items).insert(i, second),
                    None => return crash(span, format!("there is no place {i} to insert at; the list has {}, counted from 0", items.len())),
                }
                Value::List(items)
            }
            "take_while" | "drop_while" => {
                let mut end = items.len();
                for (i, item) in items.iter().enumerate() {
                    if !call(item)?.is_true() {
                        end = i;
                        break;
                    }
                }
                Value::list(if name == "take_while" { &items[..end] } else { &items[end..] }.to_vec())
            }
            "unique" | "unique_by" => {
                let mut seen = Table::default();
                for item in items.iter() {
                    let key = if name == "unique" { item.clone() } else { call(item)? };
                    if seen.get(&key).is_none() {
                        seen.set(key, Value::Void);
                        chosen.push(item.clone());
                    }
                }
                Value::list(chosen)
            }
            "find_last" => {
                for item in items.iter().rev() {
                    if call(item)?.is_true() {
                        return Ok(Some(item.clone()));
                    }
                }
                Value::None
            }
            "find_index" => {
                for (i, item) in items.iter().enumerate() {
                    if call(item)?.is_true() {
                        return Ok(Some(Value::Int(i as i64)));
                    }
                }
                Value::None
            }
            "index_of" => items.iter().position(|v| *v == arg).map_or(Value::None, |i| Value::Int(i as i64)),
            "count_by" => {
                let mut counts = Table::default();
                for item in items.iter() {
                    let key = call(item)?;
                    match counts.get_mut(&key) {
                        Some(Value::Int(n)) => *n += 1,
                        _ => counts.set(key, Value::Int(1)),
                    }
                }
                Value::Map(Arc::new(counts))
            }
            "index_by" => {
                let mut map = Table::default();
                for item in items.iter() {
                    map.set(call(item)?, item.clone());
                }
                Value::Map(Arc::new(map))
            }
            "chunks" | "windows" => {
                let Value::Int(size) = arg else { return Ok(None) };
                if size < 1 {
                    return crash(span, format!("`{name}` needs a size of 1 or more, and this is {size}"));
                }
                let size = usize::try_from(size).unwrap_or(usize::MAX);
                let list = |part: &[Value<'a>]| Value::list(part.to_vec());
                Value::list(if name == "chunks" { items.chunks(size).map(list).collect() } else { items.windows(size).map(list).collect() })
            }
            "chunk_by" => {
                let mut last = None;
                let mut run = Vec::new();
                for item in items.iter() {
                    let key = call(item)?;
                    if last.as_ref().is_some_and(|last| *last != key) {
                        chosen.push(Value::list(std::mem::take(&mut run)));
                    }
                    last = Some(key);
                    run.push(item.clone());
                }
                if !run.is_empty() {
                    chosen.push(Value::list(run));
                }
                Value::list(chosen)
            }
            "sort" => {
                let keyed = items.iter().map(|v| (v.clone(), v.clone())).collect();
                Value::list(self.sort_keyed(keyed, false, span)?)
            }
            "is_sorted" => {
                for pair in items.windows(2) {
                    if self.order_of(&pair[0], &pair[1], span)?.is_gt() {
                        return Ok(Some(Value::Bool(false)));
                    }
                }
                Value::Bool(true)
            }
            "sort_with" => Value::list(merge_sort(items.to_vec(), &mut |a, b| match self.call_value(&arg, vec![a.clone(), b.clone()], span)? {
                Value::Enum(ORDER, i, _) => Ok(i.cmp(&1)),
                _ => unsupported(span, "this order"),
            })?),
            "validate" => {
                let mut errors = Vec::new();
                for item in items.iter() {
                    match call(item) {
                        Ok(value) => chosen.push(value),
                        Err(Stop::Fail(error)) => errors.push(error),
                        Err(stop) => return Err(stop),
                    }
                }
                if errors.is_empty() { result_value(0, Value::list(chosen)) } else { result_value(1, Value::list(errors)) }
            }
            "combine_all" => {
                let Some(mut result) = items.first().cloned() else { return Ok(Some(Value::None)) };
                let Some(function) = library("Combine", "combine") else { return Ok(None) };
                for item in items.iter().skip(1) {
                    let id = self.implementation(function, &result, span)?;
                    result = self.call_declared(id, Some(result), vec![item.clone()], span)?;
                }
                result
            }
            "min" | "max" => {
                let better = if name == "min" { Ordering::Less } else { Ordering::Greater };
                let Some(mut best) = items.first() else { return Ok(Some(Value::None)) };
                for item in items.iter().skip(1) {
                    if self.order_of(item, best, span)? == better {
                        best = item;
                    }
                }
                best.clone()
            }
            "filter" => {
                for item in items.iter() {
                    if call(item)?.is_true() {
                        chosen.push(item.clone());
                    }
                }
                Value::list(chosen)
            }
            "partition" => {
                let mut rest = Vec::new();
                for item in items.iter() {
                    if call(item)?.is_true() { chosen.push(item.clone()) } else { rest.push(item.clone()) }
                }
                Value::Tuple(parts(vec![Value::list(chosen), Value::list(rest)]))
            }
            "find" => {
                for item in items.iter() {
                    if call(item)?.is_true() {
                        return Ok(Some(item.clone()));
                    }
                }
                Value::None
            }
            "any" | "all" => {
                let stop_at = name == "any";
                for item in items.iter() {
                    if call(item)?.is_true() == stop_at {
                        return Ok(Some(Value::Bool(stop_at)));
                    }
                }
                Value::Bool(!stop_at)
            }
            "sort_by" => {
                let mut keyed = Vec::with_capacity(items.len());
                for item in items.iter() {
                    keyed.push((call(item)?, item.clone()));
                }
                Value::list(self.sort_keyed(keyed, second.is_true(), span)?)
            }
            "group_by" => {
                let mut groups = Table::default();
                for item in items.iter() {
                    let key = call(item)?;
                    match groups.get_mut(&key) {
                        Some(Value::List(group)) => Arc::make_mut(group).push(item.clone()),
                        _ => groups.set(key, Value::list(vec![item.clone()])),
                    }
                }
                Value::Map(Arc::new(groups))
            }
            "sum" => {
                let mut total = ty.and_then(Value::default_of).unwrap_or(Value::Int(0));
                for item in items.iter() {
                    total = arithmetic(BinaryOp::Add, total, item, span)?;
                }
                total
            }
            "join" => {
                let Value::Str(separator) = &arg else { return Ok(None) };
                let texts: Vec<&str> = items.iter().map(|v| if let Value::Str(t) = v { &**t } else { "" }).collect();
                Value::text(texts.join(separator))
            }
            _ => return Ok(None),
        }))
    }

    fn decode(&mut self, text: &str, ty: Option<&'a Ty>, span: Span) -> Eval<'a> {
        let Some(ty) = ty.filter(|t| !t.any(&mut |t| matches!(t, Ty::Param(_) | Ty::Unknown))) else {
            return crash(span, "`json.decode` cannot run here, because the type to read is not known");
        };
        let json = match json::parse(text) {
            Ok(json) => json,
            Err(problem) => return self.failure("JsonError", problem),
        };
        match self.read_json(&json, ty, None)? {
            Ok(value) => Ok(value),
            Err(problem) => self.failure("JsonError", problem),
        }
    }
}

fn call_buffer<'a>(buffer: &Buffer<'a>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
    let mut held = buffer.items.borrow_mut();
    let length = held.len();
    let place = |n: i64| match usize::try_from(n).ok().filter(|i| *i < length) {
        Some(i) => Ok(i),
        None => outside_buffer(n, length, span),
    };
    let too_large = || crash(span, "there is not enough memory for a `Buffer` of this size");
    Ok(match (name, first, second) {
        ("length", ..) => Value::Int(length as i64),
        ("is_empty", ..) => Value::Bool(length == 0),
        ("get", Value::Int(i), _) => usize::try_from(i).ok().and_then(|i| held.get(i).cloned()).unwrap_or(Value::None),
        ("add", item, _) => {
            Arc::make_mut(&mut held).push(item);
            Value::Void
        }
        ("add_all", Value::List(items), _) => {
            Arc::make_mut(&mut held).extend(items.iter().cloned());
            Value::Void
        }
        ("remove_last", ..) => Arc::make_mut(&mut held).pop().unwrap_or(Value::None),
        ("swap", Value::Int(a), Value::Int(b)) => {
            let (a, b) = (place(a)?, place(b)?);
            Arc::make_mut(&mut held).swap(a, b);
            Value::Void
        }
        ("resize", Value::Int(wanted), item) => {
            if wanted < 0 {
                return crash(span, format!("`resize` needs a length of 0 or more, and this is {wanted}"));
            }
            let Ok(wanted) = usize::try_from(wanted) else { return too_large() };
            let items = Arc::make_mut(&mut held);
            if items.try_reserve(wanted.saturating_sub(length)).is_err() {
                return too_large();
            }
            items.resize(wanted, item);
            Value::Void
        }
        ("reverse", ..) => {
            Arc::make_mut(&mut held).reverse();
            Value::Void
        }
        ("fill", item, _) => {
            Arc::make_mut(&mut held).fill(item);
            Value::Void
        }
        ("clear", ..) => {
            *held = Arc::default();
            Value::Void
        }
        ("freeze", ..) => Value::List(std::mem::take(&mut *held)),
        _ => return unsupported(span, "this"),
    })
}

fn decimal_method<'a>(n: Decimal, name: &str, first: &Value<'a>, second: &Value<'a>, span: Span) -> Eval<'a, Option<Value<'a>>> {
    let places = |count: &Value| match count {
        Value::Int(count) => match u32::try_from(*count) {
            Ok(count) if count <= Decimal::MAX_DECIMALS => Ok(count),
            _ => crash(span, format!("a `Decimal` has 0 to {} decimals, not {count}", Decimal::MAX_DECIMALS)),
        },
        _ => unsupported(span, "this"),
    };
    let result = match (name, first) {
        ("round", count) => n.round(places(count)?).map(Value::Decimal),
        ("to_text", count) => n.to_text(places(count)?).map(Value::text),
        ("divide", Value::Decimal(by)) if *by == Decimal::default() => return crash(span, "this divides by zero"),
        ("divide", Value::Decimal(by)) => n.divide(*by, places(second)?).map(Value::Decimal),
        ("percent", Value::Int(percent)) => {
            Decimal::new((*percent).into(), 2).and_then(|part| n.multiply(part)).map(Value::Decimal)
        }
        _ => return Ok(None),
    };
    result.map_or_else(|| crash(span, TOO_MANY_DIGITS), |value| Ok(Some(value)))
}

fn text_method<'a>(text: &str, name: &str, first: &Value<'a>, second: &Value<'a>, span: Span) -> Eval<'a, Option<Value<'a>>> {
    fn list<'a, 't>(parts: impl Iterator<Item = &'t str>) -> Value<'a> {
        Value::list(parts.map(Value::text).collect())
    }
    let part = if let Value::Str(part) = first { &**part } else { "" };
    if matches!(name, "split" | "replace") && part.is_empty() {
        return crash(span, format!("`{name}` cannot look for empty text"));
    }
    Ok(Some(match name {
        "length" => Value::Int(text.chars().count() as i64),
        "is_empty" => Value::Bool(text.is_empty()),
        "is_blank" => Value::Bool(text.trim().is_empty()),
        "contains" => Value::Bool(text.contains(part)),
        "starts_with" => Value::Bool(text.starts_with(part)),
        "ends_with" => Value::Bool(text.ends_with(part)),
        "lowercase" => Value::text(text.to_lowercase()),
        "uppercase" => Value::text(text.to_uppercase()),
        "trim" => Value::text(text.trim()),
        "replace" => Value::text(text.replace(part, if let Value::Str(new) = second { new } else { "" })),
        "split" => list(text.split(part)),
        "split_whitespace" => list(text.split_whitespace()),
        "lines" => list(text.lines()),
        _ => return Ok(None),
    }))
}

fn result_value<'a>(variant: usize, value: Value<'a>) -> Value<'a> {
    Value::Enum(RESULT, variant, parts(vec![value]))
}

fn order_value<'a>(order: Ordering) -> Value<'a> {
    Value::Enum(ORDER, (order as i8 + 1) as usize, Arc::default())
}

/// A stable sort. The one in Rust's library may panic if a program's own `compare` contradicts itself.
fn merge_sort<'a, X>(mut items: Vec<X>, order: &mut dyn FnMut(&X, &X) -> Eval<'a, Ordering>) -> Eval<'a, Vec<X>> {
    if items.len() < 2 {
        return Ok(items);
    }
    let right = items.split_off(items.len() / 2);
    let mut out = Vec::with_capacity(items.len() + right.len());
    let (left, right) = (merge_sort(items, order)?, merge_sort(right, order)?);
    let (mut left, mut right) = (left.into_iter().peekable(), right.into_iter().peekable());
    while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
        out.extend(if order(a, b)?.is_gt() { right.next() } else { left.next() });
    }
    out.extend(left);
    out.extend(right);
    Ok(out)
}

fn zero_like<'a>(n: &Value<'a>) -> Value<'a> {
    match n {
        Value::Sized(kind, _) => Value::Sized(kind, 0),
        Value::Decimal(_) => Value::Decimal(Decimal::default()),
        _ => Value::Int(0),
    }
}

/// Like `<`, but also places the `Float` that is not a number.
pub(crate) fn total_order<'a>(a: &Value<'a>, b: &Value<'a>) -> Ordering {
    match (a, b) {
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())),
        _ => a.order(b).unwrap_or(Ordering::Equal),
    }
}
