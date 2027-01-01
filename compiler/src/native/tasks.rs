//! Scopes, tasks, channels and shared values, and what runs at the end of a block.
//!
//! In a program that has tasks, every function can also return `invar_cancelled` as its error, whether it can fail or not. No
//! `try` or `catch` gets that: it leaves everything up to the end of the task. On the way, all that is held is dropped and every
//! `defer` runs.

use super::*;

/// Something other than a reference that leaving a block has to deal with.
#[derive(Clone)]
pub(super) enum Late<'a> {
    /// What `defer` or `use` left for the end, and the names it can use.
    Deferred(&'a Body, Vec<Local>),
    /// A scope: its handle, and where it is.
    Scope(String, Span),
}

impl<'a> Writer<'a> {
    /// Whether a function returns an error too.
    pub(super) fn can_fail(&self, fails: &[Ty]) -> bool {
        self.has_tasks || !fails.is_empty()
    }

    /// Leaves here if the task was cancelled.
    pub(super) fn check_cancelled(&mut self, span: Span) -> Made<()> {
        if !self.has_tasks || self.body.outcome == Outcome::Never {
            return Ok(());
        }
        let (look, stop, go) = (self.fresh("look"), self.fresh("stop"), self.fresh("go"));
        let count = self.value("load atomic i64, ptr @invar_cancels monotonic, align 8");
        let seen = self.value("load i64, ptr @invar_seen");
        let same = self.value(format!("icmp eq i64 {count}, {seen}"));
        self.split(&same, &go, &look);
        self.label_after_jump(&look);
        let has_to_stop = self.value("call zeroext i1 @invar_go_on()");
        self.split(&has_to_stop, &stop, &go);
        self.label_after_jump(&stop);
        self.leave_cancelled(span)?;
        self.label_after_jump(&go);
        Ok(())
    }

    /// Leaves the function because its task was cancelled.
    pub(super) fn leave_cancelled(&mut self, span: Span) -> Made<()> {
        if self.body.outcome == Outcome::Never {
            // The runtime does not cancel views, rules and constants.
            self.end_with("unreachable");
            return Ok(());
        }
        self.fail_with(Val::new(Ty::Errors(Vec::new()), "@invar_cancelled"), span)
    }

    /// Goes on if `error` is null. An error goes to the `try` or `catch` around this.
    pub(super) fn check_error(&mut self, error: &str, fails: bool, span: Span) -> Made<()> {
        if !self.can_fail(&[]) && !fails {
            return Ok(());
        }
        let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
        let bad = self.value(format!("icmp ne ptr {error}, null"));
        self.split(&bad, &failed, &fine);
        self.label_after_jump(&failed);
        if self.has_tasks && fails {
            let (stop, other) = (self.fresh("stop"), self.fresh("error"));
            let cancelled = self.value(format!("icmp eq ptr {error}, @invar_cancelled"));
            self.split(&cancelled, &stop, &other);
            self.label_after_jump(&stop);
            self.leave_cancelled(span)?;
            self.label_after_jump(&other);
        }
        if fails { self.raise(error, span)? } else { self.leave_cancelled(span)? }
        self.label_after_jump(&fine);
        Ok(())
    }

    // ------------------------------------------------------------ The end of a block

    /// Notes what runs at the end of the block, however that is reached.
    pub(super) fn defer(&mut self, body: &'a Body) {
        let late = Late::Deferred(body, self.body.locals.clone());
        self.hold_late(late);
    }

    fn hold_late(&mut self, late: Late<'a>) {
        self.body.held.push(Held { code: String::new(), in_place: false, drop: "", back: None, late: self.body.lates.len() + 1 });
        self.body.lates.push(late);
    }

    /// Deals with one of these on the way out. `pending` is what the code leaves with.
    pub(super) fn end_late(&mut self, late: usize, pending: Option<&Val>) -> Made<()> {
        match self.body.lates[late - 1].clone() {
            Late::Scope(scope, span) => self.end_scope(&scope, true, pending, span),
            Late::Deferred(body, locals) => {
                let was_cleaning = if self.has_tasks { Some(self.value("call zeroext i1 @invar_cleaning(i1 zeroext true)")) } else { None };
                let locals = std::mem::replace(&mut self.body.locals, locals);
                let (handlers, chains, loops) = (std::mem::take(&mut self.body.handlers), std::mem::take(&mut self.body.chains), std::mem::take(&mut self.body.loops));
                self.body.deferred.push((pending.cloned(), was_cleaning.clone()));
                let variable = std::mem::replace(&mut self.variable, false);
                let done = match body {
                    Body::Block(block) => self.block(block, false).map(|_| ()),
                    Body::Expr(value) => self.run(value),
                };
                self.variable = variable;
                self.body.deferred.pop();
                (self.body.handlers, self.body.chains, self.body.loops) = (handlers, chains, loops);
                self.body.locals = locals;
                done?;
                if let Some(was_cleaning) = was_cleaning {
                    self.line(format!("call zeroext i1 @invar_cleaning(i1 zeroext {was_cleaning})"));
                }
                Ok(())
            }
        }
    }

    /// Code in a `defer` leaves the function itself. What the code around the `defer` was leaving with is forgotten.
    pub(super) fn leave_deferred(&mut self) {
        for (pending, was_cleaning) in self.body.deferred.clone().into_iter().rev() {
            if let Some(pending) = pending {
                self.drop_value(&pending);
            }
            if let Some(was_cleaning) = was_cleaning {
                self.line(format!("call zeroext i1 @invar_cleaning(i1 zeroext {was_cleaning})"));
            }
        }
    }

    // ------------------------------------------------------------ Scopes

    pub(super) fn scope(&mut self, name: &'a Name, body: &'a Block, span: Span) -> Made<()> {
        let scope = self.value("call ptr @invar_scope_begin()");
        let place = self.place("ptr");
        self.line(format!("store ptr {scope}, ptr {place}"));
        let locals = self.body.locals.len();
        self.body.locals.push(Local { name: name.text.clone(), ty: Ty::Scope, place, shared: None });
        self.hold_late(Late::Scope(scope.clone(), span));
        self.block(body, false)?;
        self.body.held.pop();
        self.body.locals.truncate(locals);
        self.end_scope(&scope, false, None, span)
    }

    fn end_scope(&mut self, scope: &str, is_early: bool, pending: Option<&Val>, span: Span) -> Made<()> {
        let stuck = self.message(span, STUCK);
        let problem = self.place("ptr");
        let error = self.value(format!("call ptr @invar_scope_end(ptr {scope}, i1 zeroext {is_early}, ptr {stuck}, ptr {problem})"));
        self.line(format!("call void @invar_drop_object(ptr {scope})"));
        let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
        let good = self.value(format!("icmp eq ptr {error}, null"));
        self.split(&good, &fine, &failed);
        self.label_after_jump(&failed);
        if let Some(pending) = pending {
            self.drop_value(pending);
        }
        let error = Val::new(Ty::Errors(Vec::new()), error);
        if self.body.outcome == Outcome::Ends {
            let problem = self.value(format!("load ptr, ptr {problem}"));
            self.fail_as(error, Some(&problem), span)?;
        } else if self.body.outcome == Outcome::Never {
            self.end_with("unreachable");
        } else {
            self.fail_with(error, span)?;
        }
        self.label_after_jump(&fine);
        Ok(())
    }

    /// The function that calls a closure without parameters for a task, and puts its result in a place.
    fn runner(&mut self, result: &Ty, span: Span) -> Made<String> {
        let result = if *result == Ty::Never { Ty::Void } else { result.clone() };
        let written = self.known(&result, span)?;
        let next = self.runners.len();
        let id = *self.runners.entry(written.clone()).or_insert(next);
        let name = format!("@run{id}");
        if id == next {
            let call = "  %at = getelementptr { i64, ptr, ptr }, ptr %env, i64 0, i32 2\n  %code = load ptr, ptr %at\n";
            let body = if written == "void" {
                "  %error = call ptr %code(ptr %env)\n  ret ptr %error\n".to_string()
            } else {
                format!("  %both = call {{ ptr, {written} }} %code(ptr %env)\n  %error = extractvalue {{ ptr, {written} }} %both, 0\n  %value = extractvalue {{ ptr, {written} }} %both, 1\n  store {written} %value, ptr %out\n  ret ptr %error\n")
            };
            let _ = write!(self.globals, "\ndefine internal ptr {name}(ptr %env, ptr %out) {{\n{call}{body}}}\n");
        }
        Ok(name)
    }

    /// `s.start(work)`, `s.spawn(work)` or `ui.start(work)`, which has no scope.
    pub(super) fn start_task(&mut self, scope: Option<&Val>, name: &str, args: &'a [Arg], span: Span) -> Made {
        let [arg] = args else { return refuse(span, "this task") };
        if let Some(scope) = scope {
            self.hold(scope);
        }
        let work = self.expr(&arg.value)?;
        if let Some(scope) = scope {
            self.let_go(scope);
        }
        let Ty::Func { result, fails, .. } = work.ty.clone() else { return if work.ty == Ty::Never { Ok(work) } else { refuse(span, "this task") } };
        let result = if *result == Ty::Never { Ty::Void } else { *result };
        let runner = self.runner(&result, span)?;
        let kind = if result == Ty::Void { "null".into() } else { self.type_name(&result) };
        let problem = self.message(span, format!("the program failed with {REASON}"));
        let ended = self.message(span, if scope.is_some() { "this scope has ended, so it cannot start tasks" } else { "`ui.start` works only while a window is open" });
        let start = match scope {
            Some(scope) => format!("{} (ptr {}, ", if name == "spawn" { "@invar_spawn" } else { "@invar_start_task" }, scope.code),
            None => "@invar_ui_start(".into(),
        };
        let task = self.value(format!("call ptr {start}ptr {}, ptr {runner}, ptr {kind}, ptr {problem}, ptr {ended})", work.code));
        if let Some(scope) = scope {
            self.drop_value(scope);
        }
        Ok(Val::new(Ty::Task(Box::new(result), fails), task))
    }

    // ------------------------------------------------------------ What tasks share

    /// `channel<Int>(capacity: 10)`, `Mutex(value)` and `Atomic(0)`
    pub(super) fn make_shared(&mut self, name: &str, args: &'a [Arg], span: Span) -> Made {
        let held = self.program.instances.get(&span).and_then(|all| all.values().next()).map(|ty| ty.fill(&self.body.types));
        let slot = Slot { name: if name == "channel" { "capacity" } else { "value" }, ty: if name == "Mutex" { held.clone() } else { Some(Ty::Int) }, default: None };
        let Some(values) = self.args(args, &[slot], None, span)? else { return Ok(Val::never()) };
        let value = &values[0];
        match (name, held) {
            ("Atomic", _) => Ok(Val::new(Ty::Atomic, self.value(format!("call ptr @invar_make_atomic(i64 {})", value.code)))),
            ("Mutex", Some(ty)) => {
                let (place, kind) = (self.spill(value, span)?, self.type_name(&ty));
                Ok(Val::new(Ty::Mutex(Box::new(ty)), self.value(format!("call ptr @invar_make_mutex(ptr {place}, ptr {kind})"))))
            }
            ("channel", Some(ty)) => {
                self.known(&ty, span)?;
                let problem = self.message(span, format!("the capacity of a channel is from 1 to 1000000, and this is {REASON}"));
                let ends = self.place("[2 x ptr]");
                self.line(format!("call void @invar_channel(i64 {}, ptr {problem}, ptr {ends})", value.code));
                let types = [Ty::Sender(Box::new(ty.clone())), Ty::Receiver(Box::new(ty))];
                let mut made = Vec::new();
                for (i, ty) in types.iter().enumerate() {
                    let at = self.value(format!("getelementptr [2 x ptr], ptr {ends}, i64 0, i64 {i}"));
                    made.push(Val::new(ty.clone(), self.value(format!("load ptr, ptr {at}"))));
                }
                self.tuple(Ty::Tuple(types.to_vec()), &made, span)
            }
            _ => refuse(span, &format!("this `{name}`")),
        }
    }

    /// A function of something that tasks share, or of `Bytes`.
    pub(super) fn shared_call(&mut self, this: Val, name: &str, args: Option<&'a [Arg]>, span: Span) -> Made {
        if this.ty == Ty::Scope {
            return self.start_task(Some(&this), name, args.unwrap_or(&[]), span);
        }
        if this.ty == Ty::Bytes {
            let result = match name {
                "length" => Val::new(Ty::Int, self.value(format!("call i64 @invar_byte_count(ptr {})", this.code))),
                "hex" if args.is_some() => Val::new(Ty::Str, self.value(format!("call ptr @invar_hex(ptr {})", this.code))),
                _ => return refuse(span, &format!("`{name}`")),
            };
            self.drop_value(&this);
            return Ok(result);
        }
        let Some(args) = args else { return refuse(span, "a function of the library as a value") };
        let slots: &[(&str, Option<Ty>)] = match (&this.ty, name) {
            (Ty::Sender(ty), "send") => &[("value", Some((**ty).clone()))],
            (Ty::Mutex(ty), "set") => &[("value", Some((**ty).clone()))],
            (Ty::Mutex(_), "update" | "update_with") => &[("change", None)],
            (Ty::Atomic, "set") => &[("value", Some(Ty::Int))],
            (Ty::Atomic, "add") => &[("by", Some(Ty::Int))],
            (Ty::Atomic, "replace") => &[("old", Some(Ty::Int)), ("new", Some(Ty::Int))],
            _ => &[],
        };
        // The names come from the library itself, so a call can use them.
        let group = match this.ty {
            Ty::Sender(_) => "Sender",
            Ty::Receiver(_) => "Receiver",
            Ty::Mutex(_) => "Mutex",
            Ty::Atomic => "Atomic",
            _ => "Task",
        };
        let Some(declared) = library(group, name) else { return refuse(span, &format!("`{name}`")) };
        let slots: Vec<Slot> = declared.params.iter().zip(slots).map(|(p, (_, ty))| Slot { name: &p.name.text, ty: ty.clone(), default: None }).collect();
        if slots.len() != declared.params.len() {
            return refuse(span, &format!("`{name}`"));
        }
        self.hold(&this);
        let Some(values) = self.args(args, &slots, None, span)? else {
            self.let_go(&this);
            return Ok(Val::never());
        };
        let result = match (&this.ty, name) {
            (Ty::Task(..), "cancel") => {
                self.line(format!("call void @invar_task_cancel(ptr {})", this.code));
                Val::void()
            }
            (Ty::Task(result, fails), "join") => self.join(&this, result, fails, span)?,
            (Ty::Sender(ty), "send") => {
                let (place, kind) = (self.spill(&values[0], span)?, self.type_name(ty));
                let (closed, stuck) = (self.message(span, "this channel is closed, so nothing can be sent"), self.message(span, STUCK));
                let error = self.value(format!("call ptr @invar_send(ptr {}, ptr {place}, ptr {kind}, ptr {closed}, ptr {stuck})", this.code));
                self.check_error(&error, false, span)?;
                Val::void()
            }
            (Ty::Sender(_), "close") => {
                self.line(format!("call void @invar_close(ptr {})", this.code));
                Val::void()
            }
            (Ty::Receiver(ty), "receive") => {
                let (found, place) = self.receive(&this, ty, span)?;
                let optional = (**ty).clone().optional();
                let none = self.none(&optional, span)?;
                let (out, some, done) = (self.spill(&none, span)?, self.fresh("some"), self.fresh("done"));
                let good = self.value(format!("icmp eq i32 {found}, 0"));
                self.split(&good, &some, &done);
                self.label_after_jump(&some);
                let value = Val::new((**ty).clone(), self.value(format!("load {}, ptr {place}", self.known(ty, span)?)));
                let value = self.convert(value, &optional, span)?;
                let written = self.known(&optional, span)?;
                self.line(format!("store {written} {}, ptr {out}", value.code));
                self.label(&done);
                Val::new(optional, self.value(format!("load {written}, ptr {out}")))
            }
            (Ty::Mutex(ty), _) => self.mutex_call(&this, ty, name, values, span)?,
            (Ty::Atomic, _) => self.atomic_call(&this, name, &values, span)?,
            _ => return refuse(span, &format!("`{name}`")),
        };
        self.let_go(&this);
        self.drop_value(&this);
        Ok(if self.body.ended { Val::never() } else { result })
    }

    fn join(&mut self, task: &Val, result: &Ty, fails: &[Ty], span: Span) -> Made {
        let written = self.known(result, span)?;
        let out = if written == "void" { "null".into() } else { self.place(&written) };
        let (stuck, cancelled) = (self.message(span, STUCK), self.message(span, "this task was cancelled, so it has no result"));
        let error = self.value(format!("call ptr @invar_task_join(ptr {}, ptr {out}, ptr {stuck}, ptr {cancelled})", task.code));
        self.check_error(&error, !fails.is_empty(), span)?;
        if written == "void" {
            return Ok(Val::void());
        }
        Ok(Val::new(result.clone(), self.value(format!("load {written}, ptr {out}"))))
    }

    /// Waits for the next value. Gives a number that is 0 if there is one, and its place.
    pub(super) fn receive(&mut self, end: &Val, ty: &Ty, span: Span) -> Made<(String, String)> {
        let written = self.known(ty, span)?;
        let (place, stuck) = (self.place(&written), self.message(span, STUCK));
        let found = self.value(format!("call i32 @invar_receive(ptr {}, ptr {place}, ptr {stuck})", end.code));
        if self.has_tasks {
            let (stop, go) = (self.fresh("stop"), self.fresh("go"));
            let cancelled = self.value(format!("icmp eq i32 {found}, 2"));
            self.split(&cancelled, &stop, &go);
            self.label_after_jump(&stop);
            self.leave_cancelled(span)?;
            self.label_after_jump(&go);
        }
        Ok((found, place))
    }

    fn mutex_call(&mut self, lock: &Val, ty: &Ty, name: &str, mut values: Vec<Val>, span: Span) -> Made {
        let written = self.known(ty, span)?;
        let get = |w: &mut Self| {
            let place = w.place(&written);
            w.line(format!("call void @invar_mutex_get(ptr {}, ptr {place})", lock.code));
            Val::new(ty.clone(), w.value(format!("load {written}, ptr {place}")))
        };
        if name == "get" {
            return Ok(get(self));
        }
        let Some(given) = values.pop() else { return refuse(span, &format!("`{name}`")) };
        self.hold(&given);
        let itself = self.message(span, "this `Mutex` is already being changed by the code around this, so it would wait for itself");
        let stuck = self.message(span, STUCK);
        let error = self.value(format!("call ptr @invar_mutex_take(ptr {}, ptr {itself}, ptr {stuck})", lock.code));
        self.check_error(&error, false, span)?;
        let (new, result) = if name == "set" {
            (given.clone(), Val::void())
        } else {
            self.body.held.push(Held { code: lock.code.clone(), in_place: false, drop: "invar_mutex_abandon", back: None, late: 0 });
            let old = get(self);
            let made = self.call_function(&given, &[old], span)?;
            self.body.held.pop();
            match (&made.ty, name) {
                (Ty::Never, _) => (made, Val::never()),
                (Ty::Tuple(types), "update_with") => {
                    let mut parts = Vec::new();
                    for i in 0..2 {
                        let part = self.field(&made.code, types, i, span)?;
                        self.keep(&part);
                        parts.push(part);
                    }
                    self.drop_value(&made);
                    let given = parts.pop().unwrap_or(Val::void());
                    (parts.remove(0), given)
                }
                _ => (made, Val::void()),
            }
        };
        self.let_go(&given);
        if name != "set" {
            self.drop_value(&given);
        }
        if new.ty == Ty::Never {
            return Ok(new);
        }
        let new = self.convert(new, ty, span)?;
        let (place, kind) = (self.spill(&new, span)?, self.type_name(ty));
        self.line(format!("call void @invar_mutex_put(ptr {}, ptr {place}, ptr {kind})", lock.code));
        Ok(result)
    }

    fn atomic_call(&mut self, number: &Val, name: &str, values: &[Val], span: Span) -> Made {
        let this = &number.code;
        Ok(match (name, values) {
            ("get", []) => Val::new(Ty::Int, self.value(format!("call i64 @invar_atomic_get(ptr {this})"))),
            ("set", [n]) => {
                self.line(format!("call void @invar_atomic_set(ptr {this}, i64 {})", n.code));
                Val::void()
            }
            ("next" | "add", _) => {
                let (out, by) = (self.place("i64"), values.first().map_or("1", |n| n.code.as_str()));
                let fits = self.value(format!("call zeroext i1 @invar_atomic_add(ptr {this}, i64 {by}, ptr {out})"));
                let over = self.value(format!("xor i1 {fits}, true"));
                self.crash_if(&over, span, "the result is too large for its type");
                if name == "add" { Val::void() } else { Val::new(Ty::Int, self.value(format!("load i64, ptr {out}"))) }
            }
            ("replace", [old, new]) => Val::new(Ty::Bool, self.value(format!("call zeroext i1 @invar_atomic_replace(ptr {this}, i64 {}, i64 {})", old.code, new.code))),
            _ => return refuse(span, &format!("`{name}`")),
        })
    }

    // ------------------------------------------------------------ Constants

    /// Whether a value of this type can have something in it that passes a test.
    fn can_hold(&self, ty: &Ty, test: &mut dyn FnMut(&Ty) -> bool, open: &mut Vec<usize>) -> bool {
        let mut named = Vec::new();
        let found = ty.any_held(&mut |t| {
            if let Ty::Named(id) = t {
                named.push(*id);
            }
            test(t)
        });
        found || named.into_iter().any(|id| {
            if open.contains(&id) {
                return false;
            }
            open.push(id);
            let parts: Vec<Ty> = match &self.program.types[id].kind {
                TypeKindInfo::Data(fields) => fields.iter().map(|f| f.ty.clone()).collect(),
                TypeKindInfo::Enum(all) => all.iter().flat_map(|(_, f)| f.iter().map(|f| f.ty.clone())).collect(),
                TypeKindInfo::Distinct(inner) => vec![inner.clone()],
                _ => Vec::new(),
            };
            parts.iter().any(|ty| self.can_hold(ty, test, open))
        })
    }

    /// Each task has constants of its own, so it cannot use one that stands for something shared.
    pub(super) fn guard_constant(&mut self, ty: &Ty, name: &str, span: Span) {
        if !self.has_tasks {
            return;
        }
        let problem = if self.can_hold(ty, &mut |t| matches!(t, Ty::Mutex(_) | Ty::Atomic), &mut Vec::new()) {
            "something that can change, so a parallel task cannot use it; pass what the task needs instead"
        } else if self.can_hold(ty, &mut |t| self.entity(t).is_some(), &mut Vec::new()) {
            "an entity, so a parallel task cannot use it"
        } else {
            return;
        };
        let is_task = self.value("call zeroext i1 @invar_is_task()");
        self.crash_if(&is_task, span, format!("the constant `{name}` holds {problem}"));
    }

    /// Writes the function that drops all constants of a thread.
    pub(super) fn drop_constants(&mut self) -> Made<()> {
        let mut all: Vec<(usize, Ty)> = self.constants.iter().map(|(id, ty)| (*id, ty.clone())).collect();
        all.sort_by_key(|(id, _)| *id);
        for (id, ty) in all {
            if self.dropper(&ty).is_none() {
                continue;
            }
            let (made, next) = (self.fresh("made"), self.fresh("next"));
            let state = self.value(format!("load i8, ptr @c{id}.state"));
            let is_made = self.value(format!("icmp eq i8 {state}, 2"));
            self.split(&is_made, &made, &next);
            self.label_after_jump(&made);
            let value = self.value(format!("load ptr, ptr @c{id}"));
            self.drop_value(&Val::new(ty, value));
            self.label(&next);
        }
        self.end_with("ret void");
        self.finish("void @invar_drop_constants()");
        self.functions = self.functions.replace("define internal void @invar_drop_constants()", "define void @invar_drop_constants()");
        Ok(())
    }
}
