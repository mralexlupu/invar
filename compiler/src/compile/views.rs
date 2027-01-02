//! Makes the code of views. It describes the window to the runtime, widget by widget.

use super::body::{Gen, Op, Spot};
use super::*;
use crate::check::{Global, Wants, find_widget, widget_place};
use crate::run::Helper;
use crate::value::tag;
use cranelift_codegen::ir::InstBuilder;
use cranelift_codegen::ir::condcodes::IntCC;

impl<'a> Gen<'_, '_, 'a> {
    pub fn view_block(&mut self, block: &'a Block) {
        let (names, depth) = (self.locals.len(), self.depth);
        block.stmts.iter().for_each(|stmt| self.view_stmt(stmt));
        self.locals.truncate(names);
        self.release(depth);
    }

    fn view_stmt(&mut self, stmt: &'a Stmt) {
        match &stmt.kind {
            StmtKind::For { variable: false, pattern, items, body } => self.for_each(pattern, items, &mut |gen_| gen_.view_block(body)),
            StmtKind::For { variable: true, pattern, items, body } => self.view_for_var(pattern, items, body),
            StmtKind::Widget { widget, children } => match &widget.kind {
                ExprKind::Call { function, args, .. } => self.widget(function, args, Some(children)),
                _ => self.widget(widget, &[], Some(children)),
            },
            StmtKind::Expr(expr) => self.view_expr(expr),
            _ => self.stmt(stmt),
        }
    }

    fn view_expr(&mut self, expr: &'a Expr) {
        match &expr.kind {
            ExprKind::If { name, condition, then, otherwise } => {
                let (yes, no, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
                let (names, depth) = (self.locals.len(), self.depth);
                self.holds(name.as_ref(), condition, yes, no);
                self.view_block(then);
                self.locals.truncate(names);
                self.release(depth);
                self.b.ins().jump(next, &[]);
                self.b.switch_to_block(no);
                if let Some(otherwise) = otherwise {
                    self.view_expr(otherwise);
                }
                self.b.ins().jump(next, &[]);
                self.b.switch_to_block(next);
            }
            ExprKind::Match { value, arms } => self.each_arm(value, arms, expr.span, &mut |gen_, body| gen_.view_expr(body)),
            ExprKind::Block(block) => self.view_block(block),
            ExprKind::Name(_) => self.widget(expr, &[], None),
            ExprKind::Call { function, args, .. } => match self.unit.program.globals.get(&function.span) {
                Some(Global::View(view)) => self.use_view(*view, args, expr.span),
                _ => self.widget(function, args, None),
            },
            _ => self.discard(expr),
        }
    }

    /// Puts what another view shows here.
    fn use_view(&mut self, view: usize, args: &'a [Arg], span: Span) {
        let program = self.unit.program;
        let depth = self.depth;
        let info = &program.views[view];
        let (from, count) = self.call_values(&info.decl.params, None, args, None);
        let this = match (&self.this, info.owner) {
            (Some((this, _)), Some(_)) => self.address(*this),
            _ => self.int(0),
        };
        let at = self.span(span);
        self.help(Helper::enter_view, &[at]);
        let result = self.push();
        let (code, values, none) = (self.unit.image.views[view].code, self.address(self.place(from)), self.int(0));
        self.enter(code, values, this, none, at, self.place(result));
        self.help(Helper::leave_view, &[]);
        for i in 0..count {
            self.mark(from + i, false);
        }
        self.release(depth);
    }

    /// `for var x in items`, whose names a `bind:` can change. It notes where they are stored.
    fn view_for_var(&mut self, pattern: &'a Pattern, items: &'a Expr, body: &'a Block) {
        let place = self.place_of(items);
        let index = self.b.declare_var(cranelift_codegen::ir::types::I64);
        let zero = self.int(0);
        self.b.def_var(index, zero);
        let mut names = Vec::new();
        paths_in(pattern, &mut Vec::new(), &mut names);
        self.for_each(pattern, items, &mut |gen_| {
            for (name, path) in &names {
                let to = gen_.push();
                gen_.copy(gen_.place(place), gen_.place(to));
                let at = gen_.push();
                let now = gen_.b.use_var(index);
                gen_.store(Op::In(super::body::Kind::Int, now), gen_.place(at));
                let args = [gen_.address(gen_.place(to)), gen_.address(gen_.place(at)), gen_.span(items.span)];
                gen_.help(Helper::place_index, &args);
                for part in path {
                    let args = [gen_.address(gen_.place(to)), gen_.num(*part)];
                    gen_.help(Helper::place_part, &args);
                }
                let args = [gen_.name(name), gen_.address(gen_.place(to))];
                gen_.help(Helper::bind_name, &args);
                gen_.forget(to);
                if let Some(local) = gen_.locals.iter_mut().rev().find(|l| l.name == *name) {
                    local.is_bound = true;
                }
            }
            let now = gen_.b.use_var(index);
            let next = gen_.b.ins().iadd_imm_s(now, 1);
            gen_.b.def_var(index, next);
            // `break` and `continue` in it have to forget the names too.
            gen_.finally(
                |gen_| {
                    gen_.view_block(body);
                    Op::Void
                },
                |gen_, how| {
                    let count = gen_.num(names.len());
                    gen_.help(Helper::unbind, &[count]);
                    how
                },
            );
        });
        self.release(place);
    }

    /// Makes one widget. `name` is where the source names it.
    fn widget(&mut self, name: &'a Expr, args: &'a [Arg], children: Option<&'a Block>) {
        let ExprKind::Name(text) = &name.kind else { unreachable!("the checker knows widgets by their name") };
        let (info, number) = (find_widget(text).expect("the checker found it"), widget_place(text).expect("the checker found it"));
        let at = [self.num(number), self.span(name.span)];
        self.attempt(Helper::begin_widget, &at);
        for (i, arg) in args.iter().enumerate() {
            let Some((param, wants)) = info.param(arg.label.as_ref().map(|l| l.text.as_str()), i) else { continue };
            let depth = self.depth;
            match wants {
                Wants::Bind => {
                    let place = self.place_of(&arg.value);
                    let at = self.address(self.place(place));
                    self.help(Helper::bind_widget, &[at]);
                    self.mark(place, false);
                }
                Wants::Handler => {
                    let function = self.eval_new(&arg.value);
                    let args = [self.address(self.place(function)), self.int((param == "on_enter").into()), self.span(arg.value.span)];
                    self.help(Helper::set_handler, &args);
                    self.mark(function, false);
                }
                Wants::Action => self.action(&arg.value),
                _ => {
                    let value = self.eval_new(&arg.value);
                    let args = [self.name(param), self.address(self.place(value))];
                    self.help(Helper::set_widget, &args);
                    self.mark(value, false);
                }
            }
            self.release(depth);
        }
        let (holds, span) = (self.int(children.is_some().into()), self.span(name.span));
        self.attempt(Helper::fill_widget, &[holds, span]);
        if let Some(children) = children {
            self.finally(
                |gen_| {
                    gen_.view_block(children);
                    Op::Void
                },
                |gen_, how| {
                    let (leaves, next) = (gen_.b.create_block(), gen_.b.create_block());
                    gen_.b.ins().brif(how, leaves, &[], next, &[]);
                    gen_.b.switch_to_block(leaves);
                    gen_.help(Helper::drop_widget, &[]);
                    gen_.b.ins().jump(next, &[]);
                    gen_.b.switch_to_block(next);
                    how
                },
            );
        }
        self.help(Helper::end_widget, &[holds]);
    }

    /// `action: books.issue(invoice)`, which is described and not run.
    fn action(&mut self, call: &'a Expr) {
        let ExprKind::Call { function, args, .. } = &call.kind else { unreachable!("the checker asks for a call") };
        let (absent, next) = (self.b.create_block(), self.b.create_block());
        let depth = self.depth;
        let (this, ty, name, at): (Spot, Option<Ty>, &str, Span) = match &function.kind {
            ExprKind::Name(name) => {
                let (this, ty) = self.this.clone().expect("the action belongs to what is around this");
                (this, ty, name, function.span)
            }
            ExprKind::Member { object, name, optional } => {
                let found = self.object(object, &args.iter().map(|a| &a.value).collect::<Vec<_>>()).at;
                if *optional {
                    let found_tag = self.tag(found);
                    let is_none = self.b.ins().icmp_imm_u(IntCC::Equal, found_tag, i64::from(tag::NONE));
                    let there = self.b.create_block();
                    self.b.ins().brif(is_none, absent, &[], there, &[]);
                    self.b.switch_to_block(there);
                }
                (found, self.ty(object).cloned(), &name.text, name.span)
            }
            _ => unreachable!("the checker asks for a call of an action"),
        };
        let found = match self.unit.program.targets.get(&at) {
            Some(Target::Attached(owner)) => self.unit.attached.get(owner).and_then(|m| m.get(name)).copied(),
            _ => None,
        };
        let Some(Attachment::Function(id)) = found else { unreachable!("the checker asks for an action") };
        let params = &self.unit.program.functions[id].decl.params;
        let (from, count) = self.call_values(params, Some((this, ty.as_ref().map(Ty::present))), args, None);
        let args = [self.num(id), self.address(this), self.address(self.place(from)), self.num(count), self.span(call.span)];
        self.attempt(Helper::set_action, &args);
        for i in 0..count {
            self.mark(from + i, false);
        }
        self.release(depth);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(absent);
        self.help(Helper::set_no_action, &[]);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }
}

/// The names in a pattern, and which parts lead to each.
fn paths_in<'a>(pattern: &'a Pattern, path: &mut Vec<usize>, out: &mut Vec<(&'a str, Vec<usize>)>) {
    match &pattern.kind {
        PatternKind::Name(name) => out.push((name, path.clone())),
        PatternKind::Typed { name, .. } => out.push((&name.text, path.clone())),
        PatternKind::Tuple(patterns) | PatternKind::Data { fields: patterns, .. } | PatternKind::Variant { fields: patterns, .. } => {
            for (i, pattern) in patterns.iter().enumerate() {
                path.push(i);
                paths_in(pattern, path, out);
                path.pop();
            }
        }
        // The checker allows no names in a list that is changed in place.
        PatternKind::Any | PatternKind::Literal(_) | PatternKind::Range { .. } | PatternKind::List { .. } => {}
    }
}
