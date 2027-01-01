//! Closures, and functions as values.
//!
//! Each is an object that starts with the address of its code. That gets the object and the arguments, and returns an error
//! and a result, as a function that can fail does, whether it can fail or not. So whoever calls it needs to know only the
//! types.

use super::*;

/// Something that a closure uses from around it.
pub(super) struct Capture {
    /// How the closure knows it.
    inside: Local,
    /// What the closure object gets: the box of a variable, or a constant's value.
    value: Val,
}

/// The type of what a closure holds for a box. Any object is dropped in the same way.
fn boxed() -> Ty {
    Ty::Errors(Vec::new())
}

fn parts_of(ty: &Ty, span: Span) -> Made<(&[Ty], &Ty)> {
    match ty {
        Ty::Func { params, result, .. } => Ok((params, result)),
        _ => refuse(span, "a call to this"),
    }
}

impl<'a> Writer<'a> {
    /// Finds a name here or, for a closure, around it.
    pub(super) fn local(&mut self, name: &str) -> Option<(Ty, String)> {
        let level = self.outer.len();
        self.local_at(level, name).map(|local| (local.ty, local.place))
    }

    fn level(&mut self, level: usize) -> &mut Body_<'a> {
        if level == self.outer.len() { &mut self.body } else { &mut self.outer[level] }
    }

    fn local_at(&mut self, level: usize, name: &str) -> Option<Local> {
        let body = self.level(level);
        if let Some(local) = body.locals.iter().rev().find(|l| l.name == name) {
            return Some(local.clone());
        }
        if let Some(found) = body.captured.as_ref()?.iter().find(|c| c.inside.name == name) {
            return Some(found.inside.clone());
        }
        let outside = self.local_at(level - 1, name)?;
        // This is read when the closure is made, which is after all of this is written.
        let value = match &outside.shared {
            Some(object) => Val::new(boxed(), object.clone()),
            None => Val::new(outside.ty.clone(), outside.place.clone()),
        };
        // The fields before it say where it is.
        let mut layout = "{ i64, ptr, ptr".to_string();
        let held: Vec<Ty> = self.level(level).captured.iter().flatten().map(|c| c.value.ty.clone()).chain([value.ty.clone()]).collect();
        for ty in &held {
            let _ = write!(layout, ", {}", self.machine_type(ty)?);
        }
        let (field, object, inner) = (self.fresh("%p"), self.fresh("%p"), self.machine_type(&outside.ty)?);
        let mut lines = format!("  {field} = getelementptr {layout} }}, ptr %env, i64 0, i32 {}\n", held.len() + 2);
        let mut inside = Local { name: name.into(), ty: outside.ty, place: field.clone(), shared: None };
        if outside.shared.is_some() {
            let place = self.fresh("%p");
            let _ = write!(lines, "  {object} = load ptr, ptr {field}\n  {place} = getelementptr {{ i64, ptr, i64, {inner} }}, ptr {object}, i64 0, i32 3\n");
            inside.place = place;
            inside.shared = Some(object);
        }
        let body = self.level(level);
        body.places.push_str(&lines);
        body.captured.as_mut()?.push(Capture { inside: inside.clone(), value });
        Some(inside)
    }

    /// The kind of a box for a variable of this type.
    pub(super) fn box_name(&mut self, ty: &Ty) -> String {
        let name = format!("@b{}", self.type_number(ty));
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::Holder(name.clone(), vec![Ty::Int, ty.clone()], None));
        }
        name
    }

    /// Writes the kind of an object that is only held: a box, or a closure, which has a text.
    pub(super) fn holder(&mut self, name: &str, types: &[Ty], text: Option<&str>) -> Made<()> {
        self.write_counting(name, types)?;
        let mut show = "null".to_string();
        if let Some(text) = text {
            show = format!("{name}.show");
            let text = self.text(text);
            self.end_with(&format!("ret ptr {text}"));
            self.finish(&format!("ptr {show}(ptr %a)"));
        }
        let size = self.size_of(&self.object_type(types, Span::default())?);
        let mut drop = format!("{name}.drop");
        if text.is_none() {
            // A box is in the list of all boxes.
            drop = format!("{name}.free");
            self.line("call void @invar_forget_box(ptr %a)");
            self.line(format!("call void {name}.drop(ptr %a)"));
            self.end_with("ret void");
            self.finish(&format!("void {drop}(ptr %a)"));
        }
        let links = self.links_of(name, types)?;
        self.declare_kind(name, [&drop, &format!("{name}.keep"), &show, "null", "null"], &size, -2, ["null", "null", "null", &links.0, &links.1]);
        Ok(())
    }

    // ------------------------------------------------------------ Making

    pub(super) fn closure(&mut self, params: &'a [Name], body: &'a Body, span: Span) -> Made {
        let Some(ty) = self.value_type(span) else { return refuse(span, "this closure") };
        let ty = ty.present().clone();
        let (types, result) = parts_of(&ty, span)?;
        self.known(&ty, span)?;
        let name = self.fresh("@l");
        let variable = std::mem::replace(&mut self.variable, false);
        self.enter(result);
        let mut head = vec!["ptr %env".to_string()];
        for (i, (param, ty)) in params.iter().zip(types).enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, param.span)?));
            self.bind(&param.text, &Val::new(ty.clone(), format!("%a{i}")), param.span)?;
        }
        match body {
            Body::Expr(value) => {
                let at = value.span;
                let value = self.expr(value)?;
                self.give_back(value, at)?;
            }
            Body::Block(block) => {
                self.block(block, false)?;
                if matches!(result, Ty::Void | Ty::Never) {
                    self.give_back(Val::void(), span)?;
                }
            }
        }
        let captured = self.leave_closure(&name, result, &head, span)?;
        self.variable = variable;
        let mut held = Vec::new();
        for Capture { value, .. } in captured {
            let value = if value.ty == boxed() { value } else { self.load_plain(value.ty, &value.code, span)? };
            self.keep(&value);
            held.push(value);
        }
        self.closure_object(&name, ty, held, "function", span)
    }

    /// Starts the code of a closure.
    pub(super) fn enter(&mut self, result: &Ty) {
        let types = self.body.types.clone();
        let body = Body_ { captured: Some(Vec::new()), result: Some(result.clone()), outcome: Outcome::Returned, types, ..Body_::default() };
        self.outer.push(std::mem::replace(&mut self.body, body));
    }

    /// Ends it. Returns what the closure uses from around it.
    pub(super) fn leave_closure(&mut self, name: &str, result: &Ty, head: &[String], span: Span) -> Made<Vec<Capture>> {
        let captured = self.body.captured.take().unwrap_or_default();
        let result = self.result_type(result, true, span)?;
        self.finish(&format!("{result} {name}({})", head.join(", ")));
        self.body = self.outer.pop().unwrap_or_default();
        Ok(captured)
    }

    fn load_plain(&mut self, ty: Ty, place: &str, span: Span) -> Made {
        let code = self.value(format!("load {}, ptr {place}", self.known(&ty, span)?));
        Ok(Val::new(ty, code))
    }

    pub(super) fn closure_object(&mut self, name: &str, ty: Ty, held: Vec<Val>, text: &str, span: Span) -> Made {
        let kind = format!("{name}.kind");
        let code = Val::new(Ty::Pointer, name);
        if held.is_empty() {
            // One is enough.
            let _ = writeln!(self.globals, "{name}.only = internal constant {{ i64, ptr, ptr }} {{ i64 -1, ptr {kind}, ptr {name} }}");
            self.jobs.push(Job::Holder(kind, vec![Ty::Pointer], Some(text.into())));
            return Ok(Val::new(ty, format!("{name}.only")));
        }
        let fields: Vec<Val> = std::iter::once(code).chain(held).collect();
        self.jobs.push(Job::Holder(kind.clone(), fields.iter().map(|f| f.ty.clone()).collect(), Some(text.into())));
        let object = self.object_of(&kind, &fields, span)?;
        Ok(Val::new(ty, object))
    }

    /// A declared function as a value.
    pub(super) fn function_value(&mut self, id: usize, span: Span) -> Made {
        let info = &self.program.functions[id];
        let Some(signature) = info.signature.as_ref().filter(|s| info.foreign.is_none() && s.generics.is_empty() && info.owner.is_none()) else { return refuse(span, "this function as a value") };
        let params = signature.params.iter().map(|p| p.ty.clone()).collect();
        let ty = Ty::Func { sendable: false, params, result: Box::new(signature.result.clone()), fails: signature.fails.clone() };
        self.known(&ty, span)?;
        if self.wanted.insert(format!("@w{id}")) {
            self.jobs.push(Job::Wrapper(id));
        }
        Ok(Val::new(ty, format!("@w{id}.only")))
    }

    /// Writes the closure for a declared function.
    pub(super) fn wrapper(&mut self, id: usize) -> Made<()> {
        let info = &self.program.functions[id];
        let (name, span) = (format!("@w{id}"), info.decl.name.span);
        let ty = self.function_value(id, span)?.ty;
        let (params, result) = parts_of(&ty, span)?;
        self.enter(result);
        let (mut head, mut values) = (vec!["ptr %env".to_string()], Vec::new());
        for (i, ty) in params.iter().enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, span)?));
            values.push(Val::new(ty.clone(), format!("%a{i}")));
        }
        let value = self.passing(span, |w| w.call_ready(id, &Known::new(), &values, span))?;
        self.give_back(value, span)?;
        self.leave_closure(&name, result, &head, span)?;
        self.closure_object(&name, ty, Vec::new(), &format!("function {}", info.decl.name.text), span)?;
        Ok(())
    }

    /// Runs code whose errors leave the function.
    pub(super) fn passing(&mut self, span: Span, work: impl FnOnce(&mut Self) -> Made) -> Made {
        let (label, place, done) = (self.fresh("caught"), self.place("ptr"), self.fresh("done"));
        self.body.handlers.push(Handler { label: label.clone(), place: place.clone(), held: self.body.held.len() });
        let value = work(self);
        self.body.handlers.pop();
        let value = value?;
        self.jump(&done);
        self.label_after_jump(&label);
        let error = self.value(format!("load ptr, ptr {place}"));
        self.fail_with(Val::new(Ty::Errors(Vec::new()), error), span)?;
        self.label_after_jump(&done);
        Ok(value)
    }

    /// A function that calls another one and gives its result as another type, or not at all.
    pub(super) fn adapt(&mut self, function: Val, to: &Ty, span: Span) -> Made {
        let (params, result) = parts_of(to, span)?;
        self.known(to, span)?;
        let name = self.fresh("@l");
        self.enter(result);
        let (mut head, mut values) = (vec!["ptr %env".to_string()], Vec::new());
        for (i, ty) in params.iter().enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, span)?));
            values.push(Val::new(ty.clone(), format!("%a{i}")));
        }
        let inner = self.field("%env", &[Ty::Pointer, function.ty.clone()], 1, span)?;
        let value = self.passing(span, |w| w.call_function(&inner, &values, span))?;
        self.give_back(value, span)?;
        self.leave_closure(&name, result, &head, span)?;
        self.closure_object(&name, to.clone(), vec![function], "function", span)
    }

    // ------------------------------------------------------------ Calling

    /// Calls a value, which is dropped after that.
    pub(super) fn call_value(&mut self, function: Val, args: &'a [Arg], span: Span) -> Made {
        if function.ty == Ty::Never {
            return Ok(function);
        }
        let (params, _) = parts_of(&function.ty, span)?;
        self.hold(&function);
        let pairs: Vec<_> = args.iter().map(|a| &a.value).zip(params.iter().cloned().map(Some)).collect();
        let values = self.all(&pairs)?;
        let result = match values {
            Some(values) => self.call_function(&function, &values, span)?,
            None => Val::never(),
        };
        self.let_go(&function);
        self.drop_value(&function);
        Ok(result)
    }

    /// Works out several values. Gives `None` if the code has left.
    pub(super) fn all(&mut self, pairs: &[(&'a Expr, Option<Ty>)]) -> Made<Option<Vec<Val>>> {
        let held = self.body.held.len();
        let mut out = Vec::new();
        for (expr, ty) in pairs {
            let value = self.expr(expr)?;
            let value = match ty {
                Some(ty) => self.convert(value, ty, expr.span)?,
                None => value,
            };
            self.hold(&value);
            out.push(value);
        }
        self.body.held.truncate(held);
        Ok((!self.body.ended).then_some(out))
    }

    /// Calls a function that is held elsewhere. It takes over the references of the arguments.
    pub(super) fn call_function(&mut self, function: &Val, args: &[Val], span: Span) -> Made {
        let Ty::Func { result, fails, .. } = &function.ty else { return refuse(span, "a call to this") };
        self.guard_stack(span);
        let code = self.field(&function.code, &[Ty::Pointer], 0, span)?.code;
        let mut list = vec![format!("ptr {}", function.code)];
        for value in args {
            list.push(format!("{} {}", self.known(&value.ty, span)?, value.code));
        }
        let written = self.result_type(result, true, span)?;
        let both = self.value(format!("call {written} {code}({})", list.join(", ")));
        self.outcome_of(&both, &written, result, !fails.is_empty(), span)
    }

    /// Takes apart what a function that can fail returned. An error goes to the `try` or `catch` around it.
    pub(super) fn outcome_of(&mut self, both: &str, written: &str, result: &Ty, fails: bool, span: Span) -> Made {
        let nothing = matches!(result, Ty::Void | Ty::Never);
        if fails {
            let error = if nothing { both.to_string() } else { self.value(format!("extractvalue {written} {both}, 0")) };
            let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
            let bad = self.value(format!("icmp ne ptr {error}, null"));
            self.split(&bad, &failed, &fine);
            self.label_after_jump(&failed);
            self.raise(&error, span)?;
            self.label_after_jump(&fine);
        }
        if *result == Ty::Never {
            self.end_with("unreachable");
            return Ok(Val::never());
        }
        let code = if nothing { String::new() } else { self.value(format!("extractvalue {written} {both}, 1")) };
        Ok(Val::new(result.clone(), code))
    }
}
