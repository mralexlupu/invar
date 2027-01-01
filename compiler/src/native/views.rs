//! Windows and views.
//!
//! A view becomes a function that describes its widgets to the runtime. What a click does is a closure, and so is what a field
//! is bound to: it reads or writes the value.

use super::collections::{Place, Step};
use super::*;
use crate::check::{Wants, find_widget};

/// A name of a `for var` in a view, and where its value is.
#[derive(Clone)]
pub(super) struct Bound {
    name: String,
    place: Place,
}

/// A number for a place in the source, which tells widgets apart.
fn number_of(span: Span) -> u64 {
    (span.start as u64) << 32 | span.end as u64 & 0xffff_ffff
}

impl<'a> Writer<'a> {
    // ------------------------------------------------------------ The module `ui`

    pub(super) fn ui(&mut self, name: &'a Name, args: Option<&'a [Arg]>, span: Span) -> Made {
        let text = |name| Slot { name, ty: Some(Ty::Str), default: None };
        match (name.text.as_str(), args) {
            ("today", _) => Ok(Val::new(Ty::Date, self.value("call i64 @invar_today()"))),
            ("ask_save_path" | "ask_open_path", Some(args)) => {
                let slots = if name.text == "ask_save_path" { vec![text("name")] } else { Vec::new() };
                let Some(values) = self.args(args, &slots, None, span)? else { return Ok(Val::never()) };
                let (why, has_to_stop) = (self.place("ptr"), self.place("i8"));
                self.line(format!("store ptr null, ptr {why}"));
                let question = values.first().map_or("null", |v| v.code.as_str());
                let path = self.value(format!("call ptr @invar_ask_path(ptr {question}, ptr {why}, ptr {has_to_stop})"));
                if let Some(name) = values.first() {
                    self.drop_value(name);
                }
                self.stop_if(&has_to_stop, span)?;
                let problem = self.value(format!("load ptr, ptr {why}"));
                let good = self.value(format!("icmp eq ptr {problem}, null"));
                self.raise_unless(&good, "UiError", |_| problem, span)?;
                Ok(Val::new(Ty::Str.optional(), path))
            }
            ("run", Some(args)) => {
                let slots = [text("title"), Slot { name: "shown", ty: None, default: None }];
                let Some(values) = self.args(args, &slots, None, span)? else { return Ok(Val::never()) };
                let Ty::Named(id) = values[1].ty else { return refuse(span, "this window") };
                let Some(view) = self.program.views.iter().position(|v| v.owner == Some(id) && v.name().is_empty()) else { return refuse(span, "this window") };
                let view = self.view_name(view);
                // Nobody calls the first view, so its calls are not nested too deeply yet.
                let (stuck, has_to_stop) = (self.message(span, STUCK), self.place("i8"));
                let problem = self.value(format!("call ptr @invar_run_window(ptr {}, ptr {}, ptr {view}, ptr {stuck}, ptr {has_to_stop})", values[0].code, values[1].code));
                for value in &values {
                    self.drop_value(value);
                }
                self.stop_if(&has_to_stop, span)?;
                let good = self.value(format!("icmp eq ptr {problem}, null"));
                self.raise_unless(&good, "UiError", |_| problem, span)?;
                Ok(Val::void())
            }
            ("start", Some(args)) => self.start_task(None, "start", args, span),
            _ => refuse(span, &format!("`ui.{}`", name.text)),
        }
    }

    /// Leaves here if the runtime says so, because the task was cancelled.
    fn stop_if(&mut self, place: &str, span: Span) -> Made<()> {
        let flag = self.value(format!("load i8, ptr {place}"));
        let has_to_stop = self.value(format!("icmp ne i8 {flag}, 0"));
        let (stop, go) = (self.fresh("stop"), self.fresh("go"));
        self.split(&has_to_stop, &stop, &go);
        self.label_after_jump(&stop);
        self.leave_cancelled(span)?;
        self.label_after_jump(&go);
        Ok(())
    }

    // ------------------------------------------------------------ Views

    fn view_name(&mut self, view: usize) -> String {
        let name = format!("@v{view}");
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::View(view));
        }
        name
    }

    /// Writes the function of a view. It gets `self` without a reference, and takes over those of its arguments.
    pub(super) fn view(&mut self, i: usize) -> Made<()> {
        let view = &self.program.views[i];
        self.body.result = Some(Ty::Void);
        self.body.in_view = true;
        let mut head = Vec::new();
        if let Some(owner) = view.owner {
            let place = self.place("ptr");
            self.line(format!("store ptr %self, ptr {place}"));
            self.body.locals.push(Local { name: "self".into(), ty: Ty::Named(owner), place, shared: None });
            head.push("ptr %self".to_string());
        }
        for (i, param) in view.decl.params.iter().enumerate() {
            let Some(ty) = self.note(param.ty.span) else { return refuse(param.ty.span, "this parameter") };
            head.push(format!("{} %a{i}", self.known(&ty, param.ty.span)?));
            self.bind(&param.name.text, &Val::new(ty, format!("%a{i}")), param.name.span)?;
        }
        self.block(&view.decl.body, false)?;
        self.give_back(Val::void(), view.decl.body.span)?;
        self.finish(&format!("void @v{i}({})", head.join(", ")));
        Ok(())
    }

    /// Writes an expression that stands for a widget or for another view. Returns whether it is one.
    pub(super) fn view_expr(&mut self, expr: &'a Expr) -> Made<bool> {
        match &expr.kind {
            ExprKind::Name(_) => self.widget(expr, &[], None)?,
            ExprKind::Call { function, args, .. } => {
                let Some(Global::View(i)) = self.program.globals.get(&function.span) else {
                    self.widget(function, args, None)?;
                    return Ok(true);
                };
                let view = &self.program.views[*i];
                let mut slots = Vec::new();
                for param in &view.decl.params {
                    slots.push(Slot { name: &param.name.text, ty: self.note(param.ty.span), default: param.default.as_ref() });
                }
                let Some(values) = self.args(args, &slots, None, expr.span)? else { return Ok(true) };
                let name = self.view_name(*i);
                self.guard_stack(expr.span);
                let mut list = Vec::new();
                let this = if view.owner.is_some() { Some(self.this(expr.span)?) } else { None };
                for value in this.iter().chain(&values) {
                    list.push(format!("{} {}", self.known(&value.ty, expr.span)?, value.code));
                }
                self.line(format!("call void @invar_enter_view(i64 {})", number_of(expr.span)));
                self.line(format!("call void {name}({})", list.join(", ")));
                self.line("call void @invar_leave_view()");
                if let Some(this) = this {
                    self.drop_value(&this);
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Describes one widget. `name` is where the source names it.
    pub(super) fn widget(&mut self, name: &'a Expr, args: &'a [Arg], children: Option<&'a Block>) -> Made<()> {
        let ExprKind::Name(title) = &name.kind else { return refuse(name.span, "this widget") };
        let Some(info) = find_widget(title) else { return refuse(name.span, &format!("`{title}`")) };
        let deep = self.message(name.span, "widgets are inside each other too deeply; does a view contain itself without end?");
        self.line(format!("call void @invar_widget(i32 {}, i64 {}, ptr {deep})", info.kind as i32, number_of(name.span)));
        for (i, arg) in args.iter().enumerate() {
            let Some((param, wants)) = info.param(arg.label.as_ref().map(|l| l.text.as_str()), i) else { continue };
            self.widget_argument(param, wants, &arg.value)?;
        }
        self.line("call void @invar_open_widget()");
        if let Some(children) = children {
            self.block(children, false)?;
        }
        self.line("call void @invar_close_widget()");
        Ok(())
    }

    fn widget_argument(&mut self, param: &str, wants: Wants, value: &'a Expr) -> Made<()> {
        let span = value.span;
        match wants {
            Wants::Bind => {
                let held = self.body.held.len();
                let place = self.find_place(value)?;
                self.bind_widget(place, span)?;
                self.leave(held)?;
                self.body.held.truncate(held);
            }
            Wants::Handler => {
                let function = self.expr(value)?;
                let wanted = Ty::Func { sendable: false, params: Vec::new(), result: Box::new(Ty::Void), fails: Vec::new() };
                let function = self.convert(function, &wanted, span)?;
                self.line(format!("call void @invar_widget_call(ptr {}, i32 {})", function.code, i32::from(param == "on_enter")));
            }
            Wants::Action => self.describe(value)?,
            _ => {
                let value = self.expr(value)?;
                match (param, &value.ty) {
                    ("key", _) => {
                        let hash = self.hash(&value, span)?;
                        self.line(format!("call void @invar_widget_key(i64 {hash})"));
                        self.drop_value(&value);
                    }
                    ("selected", _) => self.line(format!("call void @invar_widget_selected(i1 zeroext {})", value.code)),
                    (_, Ty::Str) => {
                        let place = ["text", "hint", "shortcut"].iter().position(|p| *p == param).unwrap_or_default();
                        self.line(format!("call void @invar_widget_text(i32 {place}, ptr {})", value.code));
                    }
                    (_, Ty::Int) => {
                        let place = ["width", "height", "grow", "spacing"].iter().position(|p| *p == param).unwrap_or_default();
                        self.line(format!("call void @invar_widget_number(i32 {place}, i64 {})", value.code));
                    }
                    _ => return refuse(span, "this value for a widget"),
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ Bindings

    /// The place of a name that a `for var` around this widget made.
    pub(super) fn bound_place(&self, name: &str) -> Option<Place> {
        self.body.bound.iter().rev().find(|b| b.name == name).map(|b| b.place.clone())
    }

    /// Notes where each name of a pattern is stored.
    pub(super) fn bind_places(&mut self, pattern: &'a Pattern, place: Place) -> Made<()> {
        let patterns = match &pattern.kind {
            PatternKind::Any => return Ok(()),
            PatternKind::Name(name) => {
                self.body.bound.push(Bound { name: name.clone(), place });
                return Ok(());
            }
            PatternKind::Tuple(patterns) | PatternKind::Data { fields: patterns, .. } => patterns,
            _ => return refuse(pattern.span, "this pattern after `for var`"),
        };
        for (i, pattern) in patterns.iter().enumerate() {
            let mut part = place.clone();
            part.steps.push(Step::Field(i));
            self.bind_places(pattern, part)?;
        }
        Ok(())
    }

    /// Connects the widget that is being described to a place, with a closure that reads and writes it. The closure holds the
    /// entity and the keys on the way.
    fn bind_widget(&mut self, place: Place, span: Span) -> Made<()> {
        let Some((entity, field)) = place.origin.clone() else { return refuse(span, "a binding to this") };
        let ty = self.place_type(&place, span)?;
        let mut held = vec![entity.clone()];
        held.extend(place.steps.iter().filter_map(|s| if let Step::Index(at, _) = s { Some(at.clone()) } else { None }));
        held.iter().for_each(|value| self.keep(value));
        let types: Vec<Ty> = std::iter::once(Ty::Pointer).chain(held.iter().map(|v| v.ty.clone())).collect();

        let name = self.fresh("@l");
        let types_here = self.body.types.clone();
        self.outer.push(std::mem::replace(&mut self.body, Body_ { types: types_here, ..Body_::default() }));
        let entity = self.field("%env", &types, 1, span)?;
        let mut inside = self.entity_place_at(&entity, &field, span)?;
        let mut next = 2;
        for step in &place.steps {
            inside.steps.push(match step {
                Step::Field(i) => Step::Field(*i),
                Step::Index(_, span) => {
                    let at = self.field("%env", &types, next, *span)?;
                    next += 1;
                    Step::Index(at, *span)
                }
            });
        }
        let written = self.known(&ty, span)?;
        let (writes, reads) = (self.fresh("writes"), self.fresh("reads"));
        self.split("%writes", &writes, &reads);
        self.label_after_jump(&reads);
        let value = self.read_place(&inside)?;
        self.keep(&value);
        self.line(format!("store {written} {}, ptr %place", value.code));
        self.end_with("ret void");
        self.label_after_jump(&writes);
        let value = self.value(format!("load {written}, ptr %place"));
        self.put(&inside, AssignOp::Set, Val::new(ty.clone(), value), span)?;
        self.end_with("ret void");
        self.finish(&format!("void {name}(ptr %env, i1 zeroext %writes, ptr %place)"));
        self.body = self.outer.pop().unwrap_or_default();

        let access = self.closure_object(&name, Ty::Errors(Vec::new()), held, "function", span)?;
        let (low, high) = ty.range().unwrap_or_default();
        let form = match &ty {
            Ty::Str => 0,
            Ty::Bool => 1,
            Ty::Int | Ty::Sized(_) => 2,
            Ty::Float => 3,
            Ty::Decimal => 4,
            Ty::Date => 5,
            _ => return refuse(span, "a binding to a value of this type"),
        };
        let kind = self.type_name(&ty);
        self.line(format!("call void @invar_widget_bind(ptr {}, i32 {form}, i64 {low}, i64 {high}, ptr {kind})", access.code));
        Ok(())
    }

    // ------------------------------------------------------------ Actions

    /// Works out what `action: books.issue(invoice)` calls, without running it. The button is off if that is not allowed now.
    fn describe(&mut self, call: &'a Expr) -> Made<()> {
        let span = call.span;
        let ExprKind::Call { function, args, .. } = &call.kind else { return refuse(span, "this action") };
        let (this, name, at, optional) = match &function.kind {
            ExprKind::Name(name) => (self.this(span)?, name, function.span, false),
            ExprKind::Member { object, name, optional } => (self.chain(object)?, &name.text, name.span, *optional),
            _ => return refuse(span, "this action"),
        };
        let (off, done) = (self.fresh("off"), self.fresh("done"));
        let held = self.body.held.len();
        let this = if optional || this.ty.is_optional() {
            let present = self.is_present(&this, span)?;
            self.go_on_if(&present, &off, held)?;
            self.unwrap(&this, span)?
        } else {
            this
        };
        let Some(id) = self.attached_function(&this.ty, name) else { return refuse(at, "this action") };
        let info = &self.program.functions[id];
        let (Some(_), Some(signature)) = (&info.action, self.signature(id, &Known::new())) else { return refuse(at, "this action") };
        let values = self.call_args(&info.decl.params, &signature.params, &Known::new(), Some(&this), args, span)?;
        let Some(values) = values else { return Ok(()) };
        let all: Vec<Val> = std::iter::once(this).chain(values).collect();
        for value in &all {
            self.hold(value);
        }
        let allowed = format!("@f{id}.allowed");
        if self.wanted.insert(allowed.clone()) {
            self.jobs.push(Job::Allowed(id));
        }
        let list: Vec<String> = all.iter().map(|v| Ok(format!("{} {}", self.known(&v.ty, span)?, v.code))).collect::<Made<_>>()?;
        let fits = self.value(format!("call zeroext i1 {allowed}({})", list.join(", ")));
        self.go_on_if(&fits, &off, held)?;
        self.body.held.truncate(held);

        // A closure that holds the values and calls the action with them.
        let code = self.fresh("@l");
        let types: Vec<Ty> = std::iter::once(Ty::Pointer).chain(all.iter().map(|v| v.ty.clone())).collect();
        self.enter(&Ty::Void);
        let mut values = Vec::new();
        for i in 1..types.len() {
            let value = self.field("%env", &types, i, span)?;
            self.keep(&value);
            values.push(value);
        }
        let result = self.passing(span, |w| w.call_ready(id, &Known::new(), &values, span))?;
        self.give_back(result, span)?;
        self.leave_closure(&code, &Ty::Void, &["ptr %env".into()], span)?;
        let run = self.closure_object(&code, Ty::Errors(Vec::new()), all, "function", span)?;
        self.line(format!("call void @invar_widget_call(ptr {}, i32 2)", run.code));
        self.jump(&done);
        self.label_after_jump(&off);
        self.line("call void @invar_widget_call(ptr null, i32 2)");
        self.label(&done);
        Ok(())
    }

    /// Writes the function that says whether an action is allowed now. It gets its values without references.
    pub(super) fn allowed(&mut self, id: usize) -> Made<()> {
        let info = &self.program.functions[id];
        let at = info.decl.name.span;
        let (Some(owner), Some(signature), Some((when, _))) = (&info.owner, self.signature(id, &Known::new()), info.action) else { return refuse(at, "this action") };
        let mut head = vec![format!("{} %self", self.known(owner, at)?)];
        let mut names = vec![("self", owner.clone(), "%self".to_string())];
        for (i, (ty, written)) in signature.params.iter().zip(&info.decl.params).enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, at)?));
            names.push((&written.name.text, ty.clone(), format!("%a{i}")));
        }
        for (name, ty, code) in names {
            let place = self.spill(&Val::new(ty.clone(), code), at)?;
            self.body.locals.push(Local { name: name.into(), ty, place, shared: None });
        }
        let (gone, there) = (self.fresh("gone"), self.fresh("there"));
        let removed = self.value("call zeroext i1 @invar_was_removed(ptr %self)");
        self.split(&removed, &gone, &there);
        self.label_after_jump(&gone);
        self.end_with("ret i1 false");
        self.label_after_jump(&there);
        let allowed = match when {
            Some(when) => self.expr(when)?.code,
            None => "true".into(),
        };
        self.end_with(&format!("ret i1 {allowed}"));
        self.finish(&format!("zeroext i1 @f{id}.allowed({})", head.join(", ")));
        Ok(())
    }

    /// A function of a value as a value itself. It holds what it belongs to.
    pub(super) fn bound_function(&mut self, this: Val, id: usize, span: Span) -> Made {
        let info = &self.program.functions[id];
        let Some(signature) = self.signature(id, &Known::new()).filter(|_| info.signature.as_ref().is_some_and(|s| s.generics.is_empty())) else { return refuse(span, "this function as a value") };
        let ty = Ty::Func { sendable: false, params: signature.params.clone(), result: Box::new(signature.result.clone()), fails: signature.fails.clone() };
        self.known(&ty, span)?;
        let code = self.fresh("@l");
        self.enter(&signature.result);
        let (mut head, mut values) = (vec!["ptr %env".to_string()], vec![self.field("%env", &[Ty::Pointer, this.ty.clone()], 1, span)?]);
        self.keep(&values[0].clone());
        for (i, ty) in signature.params.iter().enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, span)?));
            values.push(Val::new(ty.clone(), format!("%a{i}")));
        }
        let result = self.passing(span, |w| w.call_ready(id, &Known::new(), &values, span))?;
        self.give_back(result, span)?;
        self.leave_closure(&code, &signature.result, &head, span)?;
        self.closure_object(&code, ty, vec![this], &format!("function {}", info.decl.name.text), span)
    }
}
