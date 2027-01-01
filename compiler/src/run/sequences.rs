//! `Iterate`: elements that are made only when something asks for them.

use super::*;
use crate::value::Sequence;

impl<'a> Machine<'a, '_> {
    pub fn sequence(&mut self, kind: Sequence, state: Vec<Value<'a>>) -> Value<'a> {
        // A buffer, because a sequence can be part of a circle of references in the same way.
        match self.buffer(parts(state)) {
            Value::Buffer(state) => Value::Sequence(kind, state),
            other => other,
        }
    }

    /// The next element of an `Iterate`, or of a type that has its own `next`.
    pub fn next_item(&mut self, from: &Value<'a>, span: Span) -> Eval<'a, Option<Value<'a>>> {
        self.guard_stack(span)?;
        let Value::Sequence(kind, state) = from else {
            let Some(function) = library("Next", "next") else { return unsupported(span, "this loop") };
            let id = self.implementation(function, from, span)?;
            let found = self.call_declared(id, Some(from.clone()), Vec::new(), span)?;
            return Ok(Some(found).filter(|v| !v.is_none()));
        };
        let part = |i: usize| state.items.borrow()[i].clone();
        let number = |i: usize| if let Value::Int(n) = state.items.borrow()[i] { n } else { 0 };
        let set = |i: usize, value: Value<'a>| Arc::make_mut(&mut state.items.borrow_mut())[i] = value;
        Ok(match kind {
            Sequence::Items => {
                let at = number(1);
                let found = match &state.items.borrow()[0] {
                    Value::List(items) => items.get(at as usize).cloned(),
                    Value::Range(range) => (i128::from(at) < range.count).then(|| Value::Int(range.at(at.into()))),
                    _ => None,
                };
                if found.is_some() {
                    set(1, Value::Int(at + 1));
                }
                found
            }
            Sequence::Repeat => {
                let mut item = part(0);
                if part(2).is_true() {
                    item = self.call_value(&part(1), vec![item], span)?;
                    set(0, item.clone());
                }
                set(2, Value::Bool(true));
                Some(item)
            }
            Sequence::Unfold => {
                let old = part(0);
                // `Void` cannot be a state, so it marks the end.
                if matches!(old, Value::Void) {
                    return Ok(None);
                }
                match self.call_value(&part(1), vec![old], span)? {
                    Value::Tuple(pair) => {
                        set(0, pair[1].clone());
                        Some(pair[0].clone())
                    }
                    _ => {
                        set(0, Value::Void);
                        None
                    }
                }
            }
            Sequence::Map => match self.next_item(&part(0), span)? {
                Some(item) => Some(self.call_value(&part(1), vec![item], span)?),
                None => None,
            },
            Sequence::Filter => {
                let (from, keep) = (part(0), part(1));
                while let Some(item) = self.next_item(&from, span)? {
                    if self.call_value(&keep, vec![item.clone()], span)?.is_true() {
                        return Ok(Some(item));
                    }
                }
                None
            }
            Sequence::Take => {
                let left = number(1);
                // At the end, nothing more is asked for, which could take long or never end.
                if left == 0 {
                    return Ok(None);
                }
                set(1, Value::Int(left - 1));
                self.next_item(&part(0), span)?
            }
            Sequence::Drop => {
                let from = part(0);
                while number(1) > 0 {
                    set(1, Value::Int(number(1) - 1));
                    if self.next_item(&from, span)?.is_none() {
                        set(1, Value::Int(0));
                    }
                }
                self.next_item(&from, span)?
            }
            Sequence::TakeWhile => {
                if part(2).is_true() {
                    return Ok(None);
                }
                let item = self.next_item(&part(0), span)?;
                if let Some(item) = &item
                    && self.call_value(&part(1), vec![item.clone()], span)?.is_true()
                {
                    return Ok(Some(item.clone()));
                }
                set(2, Value::Bool(true));
                None
            }
            Sequence::Enumerate => self.next_item(&part(0), span)?.map(|item| {
                let at = number(1);
                set(1, Value::Int(at + 1));
                Value::Tuple(parts(vec![Value::Int(at), item]))
            }),
            Sequence::Zip => match self.next_item(&part(0), span)? {
                Some(a) => self.next_item(&part(1), span)?.map(|b| Value::Tuple(parts(vec![a, b]))),
                None => None,
            },
            Sequence::FlatMap => loop {
                let at = number(3);
                if let Value::List(items) = part(2)
                    && let Some(item) = items.get(at as usize)
                {
                    set(3, Value::Int(at + 1));
                    return Ok(Some(item.clone()));
                }
                let Some(item) = self.next_item(&part(0), span)? else { return Ok(None) };
                let more = self.call_value(&part(1), vec![item], span)?;
                set(2, more);
                set(3, Value::Int(0));
            },
            Sequence::Chunks => {
                let (from, size) = (part(0), number(1));
                let mut out = Vec::new();
                while (out.len() as i64) < size {
                    let Some(item) = self.next_item(&from, span)? else { break };
                    out.push(item);
                }
                (!out.is_empty()).then(|| Value::list(out))
            }
            Sequence::Cycle => {
                let from = part(0);
                if !from.is_none() {
                    if let Some(item) = self.next_item(&from, span)? {
                        // In place, since copying the elements so far each time would be slow.
                        if let Value::List(seen) = &mut Arc::make_mut(&mut state.items.borrow_mut())[1] {
                            Arc::make_mut(seen).push(item.clone());
                        }
                        return Ok(Some(item));
                    }
                    set(0, Value::None);
                }
                let at = number(2);
                let found = match &state.items.borrow()[1] {
                    Value::List(seen) if !seen.is_empty() => Some((seen[at as usize].clone(), (at + 1) % seen.len() as i64)),
                    _ => None,
                };
                found.map(|(item, next)| {
                    set(2, Value::Int(next));
                    item
                })
            }
        })
    }

    pub(super) fn for_sequence(&mut self, from: &Value<'a>, pattern: &'a Pattern, body: &'a Block, span: Span, env: &mut Env<'a>) -> Eval<'a, ()> {
        while let Some(item) = self.next_item(from, span)? {
            self.go_on()?;
            let size = env.vars.len();
            self.matches(pattern, &item, env)?;
            let result = self.block(body, env);
            env.vars.truncate(size);
            match result {
                Ok(_) | Err(Stop::Continue) => {}
                Err(Stop::Break) => break,
                Err(stop) => return Err(stop),
            }
        }
        Ok(())
    }

    pub fn sequence_method(&mut self, this: &Value<'a>, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        let from = this.clone();
        let least = if name == "chunks" { 1 } else { 0 };
        if let ("take" | "drop" | "chunks", Value::Int(n)) = (name, &first)
            && *n < least
        {
            return crash(span, format!("`{name}` needs a number of {least} or more, and this is {n}"));
        }
        let lazy = match name {
            "map" => Some((Sequence::Map, vec![from, first.clone()])),
            "filter" => Some((Sequence::Filter, vec![from, first.clone()])),
            "take" => Some((Sequence::Take, vec![from, first.clone()])),
            "drop" => Some((Sequence::Drop, vec![from, first.clone()])),
            "take_while" => Some((Sequence::TakeWhile, vec![from, first.clone(), Value::Bool(false)])),
            "enumerate" => Some((Sequence::Enumerate, vec![from, Value::Int(0)])),
            "zip" => Some((Sequence::Zip, vec![from, first.clone()])),
            "flat_map" => Some((Sequence::FlatMap, vec![from, first.clone(), Value::list(Vec::new()), Value::Int(0)])),
            "chunks" => Some((Sequence::Chunks, vec![from, first.clone()])),
            "cycle" => Some((Sequence::Cycle, vec![from, Value::list(Vec::new()), Value::Int(0)])),
            _ => None,
        };
        if let Some((kind, state)) = lazy {
            return Ok(self.sequence(kind, state));
        }
        if name == "next" {
            return Ok(self.next_item(this, span)?.unwrap_or(Value::None));
        }
        let mut out = Vec::new();
        let (mut result, mut count) = (first.clone(), 0);
        while let Some(item) = self.next_item(this, span)? {
            self.go_on()?;
            match name {
                "to_list" => out.push(item),
                "fold" => result = self.call_value(&second, vec![result, item], span)?,
                _ => {
                    let found = self.call_value(&first, vec![item.clone()], span)?.is_true();
                    match name {
                        "find" if found => return Ok(item),
                        "any" if found => return Ok(Value::Bool(true)),
                        "all" if !found => return Ok(Value::Bool(false)),
                        _ => count += i64::from(found),
                    }
                }
            }
        }
        Ok(match name {
            "to_list" => Value::list(out),
            "fold" => result,
            "find" => Value::None,
            "count" => Value::Int(count),
            _ => Value::Bool(name == "all"),
        })
    }
}
