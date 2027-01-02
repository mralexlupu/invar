//! Makes the code of expressions.
//!
//! `eval` leaves a value where the caller wants it, or in a register if its type allows that. The places that it needs on
//! the way are gone afterwards.

use super::body::{Exit, Gen, Kind, Op, Region, Spot, Storage};
use super::*;
use crate::check::{COLLECTIONS, GRID, Global, HASH_MAP, HASH_SET, MODULES, MULTI_MAP, has_attribute};
use crate::run::Helper;
use crate::run::operator;
use crate::types::SIZED;
use crate::decimal::Decimal;
use crate::value::{HELD_AT, SIZED_AT, tag};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{InstBuilder, StackSlotData, StackSlotKind, Value as Ssa, types};

/// A value that another step of the code uses.
pub(super) struct Object {
    pub at: Spot,
    /// The place it was made in, so that whatever uses it may take it.
    pub own: Option<usize>,
}

impl<'a> Gen<'_, '_, 'a> {
    /// The type of an expression, if the checker always found the same.
    pub fn ty(&self, expr: &Expr) -> Option<&'a Ty> {
        if let ExprKind::Closure { .. } = expr.kind {
            // One that the parser made has the place of its body.
            return None;
        }
        self.unit.program.statics.get(&expr.span).filter(|ty| **ty != Ty::Unknown)
    }
    pub fn note(&self, span: Span) -> Option<&'a Ty> {
        self.unit.program.notes.get(&span)
    }
    fn kind(&self, expr: &Expr) -> Option<Kind> {
        self.ty(expr).and_then(Kind::of)
    }

    // ------------------------------------------------------------ Ways to use an expression

    /// Works out a value. It is in a register if it has a type for that.
    pub fn eval(&mut self, expr: &'a Expr, to: Spot) -> Op {
        let op = self.eval_any(expr, to);
        match self.kind(expr) {
            Some(kind) => self.as_kind(op, kind, to, expr.span),
            None => op,
        }
    }

    fn as_kind(&mut self, op: Op, kind: Kind, at: Spot, span: Span) -> Op {
        match op {
            Op::In(found, _) if found == kind => op,
            Op::There => Op::In(kind, self.unbox(at, kind, Some(span))),
            // Code that never gets here, such as after `return`.
            _ => Op::In(kind, self.nothing(kind)),
        }
    }

    fn nothing(&mut self, kind: Kind) -> Ssa {
        match kind {
            Kind::Int | Kind::Sized(_) => self.int(0),
            Kind::Bool => self.b.ins().iconst(types::I8, 0),
            Kind::Float => self.b.ins().f64const(0.0),
        }
    }

    /// Works out a value into a new place on top.
    pub fn eval_new(&mut self, expr: &'a Expr) -> usize {
        let place = self.push();
        self.eval_into(expr, place);
        place
    }
    /// The same for a place that is there, whatever its height.
    pub fn eval_into(&mut self, expr: &'a Expr, place: usize) {
        let spot = self.place(place);
        let op = self.eval(expr, spot);
        self.store(op, spot);
        self.mark(place, matches!(op, Op::There));
    }

    /// Works out a value of this kind.
    pub fn eval_kind(&mut self, expr: &'a Expr, kind: Kind) -> Ssa {
        let place = self.push();
        let spot = self.place(place);
        let op = self.eval(expr, spot);
        let Op::In(_, value) = self.as_kind(op, kind, spot, expr.span) else { unreachable!("it has a kind") };
        self.forget(place);
        value
    }
    pub fn condition(&mut self, expr: &'a Expr) -> Ssa {
        self.eval_kind(expr, Kind::Bool)
    }

    /// Runs an expression for what it does.
    pub fn discard(&mut self, expr: &'a Expr) {
        match &expr.kind {
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) | ExprKind::Unsafe(_) => self.branches(expr, None, &mut |gen_, part, _| {
                gen_.discard(part);
                Op::Void
            }),
            _ => {
                let place = self.push();
                let op = self.eval_any(expr, self.place(place));
                self.mark(place, matches!(op, Op::There));
                self.release(place);
                Op::Void
            }
        };
    }

    /// Where the value of an expression is already, if looking at it there is as good as having it.
    fn there(&self, expr: &Expr) -> Option<Spot> {
        match &expr.kind {
            ExprKind::Name(name) if !self.unit.program.globals.contains_key(&expr.span) => match self.local(name)?.storage {
                Storage::Spot(spot, false) => Some(spot),
                _ => None,
            },
            ExprKind::SelfValue => self.this.as_ref().map(|(spot, _)| *spot),
            _ => None,
        }
    }

    /// A value to look at. `before` is what runs before that, which could change a variable.
    pub fn object(&mut self, expr: &'a Expr, before: &[&'a Expr]) -> Object {
        if let Some(at) = self.there(expr).filter(|_| before.iter().all(|e| is_calm(e))) {
            return Object { at, own: None };
        }
        let place = self.eval_new(expr);
        Object { at: self.place(place), own: Some(place) }
    }

    /// Puts an `Op` in a place of its own if it is in a register, so that it has an address.
    fn placed(&mut self, op: Op) -> Spot {
        let place = self.push();
        let spot = self.place(place);
        self.store(op, spot);
        spot
    }

    // ------------------------------------------------------------ Expressions

    fn eval_any(&mut self, expr: &'a Expr, to: Spot) -> Op {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(text) => self.number(text, false, span, to),
            ExprKind::Float(text) => match self.note(span) {
                Some(Ty::Decimal) => self.any_number(text, false, &Ty::Decimal, span, to),
                _ => Op::In(Kind::Float, self.b.ins().f64const(text.parse::<f64>().unwrap_or(f64::INFINITY))),
            },
            ExprKind::Char(c) => {
                let (c, to) = (self.int(u32::from(*c).into()), self.address(to));
                self.help(Helper::letter, &[c, to]);
                Op::There
            }
            ExprKind::Bool(b) => Op::In(Kind::Bool, self.b.ins().iconst(types::I8, i64::from(*b))),
            ExprKind::None => {
                self.set_tag(to, tag::NONE);
                Op::There
            }
            ExprKind::Str(parts) => self.text(parts, to),
            ExprKind::SelfValue => {
                let (spot, _) = self.this.clone().expect("the checker allows `self` only where there is one");
                self.copy(spot, to);
                Op::There
            }
            ExprKind::Name(name) => self.named(name, expr, to),
            ExprKind::Variant(name) => self.short_variant(span, name, &[], to),
            ExprKind::Member { .. } | ExprKind::Index { .. } | ExprKind::Call { .. } => self.whole_chain(expr, to),
            ExprKind::List(items) => {
                let from = self.evals(items.iter());
                let ty = self.unit.ty(self.note(span).unwrap_or(&Ty::Unknown));
                self.made(Helper::list, from, items.len(), &[ty], Some(span), to)
            }
            ExprKind::Map(entries) => {
                let from = self.evals(entries.iter().flat_map(|(k, v)| [k, v]));
                let ty = self.unit.ty(self.note(span).unwrap_or(&Ty::Unknown));
                self.made(Helper::map, from, entries.len(), &[ty], Some(span), to)
            }
            ExprKind::Tuple(items) => {
                let from = self.evals(items.iter());
                self.made(Helper::tuple, from, items.len(), &[], None, to)
            }
            ExprKind::Range { start: Some(start), end: Some(end), inclusive } => {
                let (start, end) = (self.eval_kind(start, Kind::Int), self.eval_kind(end, Kind::Int));
                let (inclusive, to) = (self.int((*inclusive).into()), self.address(to));
                self.help(Helper::range, &[start, end, inclusive, to]);
                Op::There
            }
            ExprKind::Range { .. } => unreachable!("the checker allows a range without an end only in `[ ]`"),
            ExprKind::With { object, fields } => self.with(object, fields, span, to),
            ExprKind::Unary { op: UnaryOp::Not, value } => {
                let value = self.condition(value);
                Op::In(Kind::Bool, self.b.ins().bxor_imm_u(value, 1))
            }
            ExprKind::Unary { op: UnaryOp::Negate, value } => self.negative(value, span, to),
            ExprKind::Binary { op, left, right } => self.binary(*op, left, right, span, to),
            ExprKind::Try(value) => self.catch(
                |gen_| gen_.eval(value, to),
                |gen_| {
                    let span = gen_.span(span);
                    gen_.help(Helper::leave, &[span]);
                    gen_.exit(Exit::Stop);
                },
            ),
            ExprKind::Fallback { value, fallback } => self.fallback(value, fallback, to),
            ExprKind::Catch { value, fallback } => self.caught(value, None, to, |gen_| gen_.eval(fallback, to)),
            ExprKind::CatchBlock { value, error, body } => self.caught(value, Some(&error.text), to, |gen_| gen_.block(body, Some(to))),
            ExprKind::Closure { params, body, .. } => self.closure(params, body, span, to),
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block(_) | ExprKind::Unsafe(_) => {
                let kind = self.kind(expr);
                let result = kind.map(|kind| {
                    let variable = self.b.declare_var(kind.register());
                    (kind, variable)
                });
                self.branches(expr, Some(to), &mut |gen_, part, block| {
                    let op = match block {
                        Some(block) => gen_.block(block, Some(to)),
                        None => gen_.eval(part, to),
                    };
                    if let Some((kind, variable)) = result {
                        let Op::In(_, value) = gen_.as_kind(op, kind, to, part.span) else { unreachable!("it has a kind") };
                        gen_.b.def_var(variable, value);
                    } else {
                        gen_.store(op, to);
                    }
                    Op::There
                });
                match result {
                    Some((kind, variable)) => Op::In(kind, self.b.use_var(variable)),
                    None => Op::There,
                }
            }
            ExprKind::Parallel(works) => self.parallel(works, span, to),
            ExprKind::Return(value) => {
                let op = match value {
                    Some(value) => {
                        let place = self.push();
                        let op = self.eval(value, self.place(place));
                        // The result can hold one already if `defer` has a `return` too.
                        if self.regions.iter().any(|r| matches!(r, Region::Finally { .. })) {
                            self.drop_at(self.result);
                        }
                        if let Op::There = op {
                            self.shift(self.place(place), self.result);
                        }
                        self.forget(place);
                        op
                    }
                    None => Op::Void,
                };
                self.store(op, self.result);
                self.exit(Exit::Return);
                Op::Void
            }
            ExprKind::Fail(value) => {
                let place = self.eval_new(value);
                let (at, span) = (self.address(self.place(place)), self.span(span));
                self.help(Helper::fail, &[at, span]);
                self.exit(Exit::Stop);
                self.forget(place);
                Op::Void
            }
            ExprKind::Break => {
                self.exit(Exit::Break);
                Op::Void
            }
            ExprKind::Continue => {
                self.exit(Exit::Continue);
                Op::Void
            }
        }
    }

    /// Works out values into places next to each other, and gives the first.
    pub fn evals(&mut self, items: impl Iterator<Item = &'a Expr>) -> usize {
        let items: Vec<&'a Expr> = items.collect();
        let first = self.depth;
        for _ in &items {
            self.push();
        }
        for (i, item) in items.into_iter().enumerate() {
            self.eval_into(item, first + i);
        }
        first
    }

    /// Makes a value out of those from a place on, which the helper takes.
    fn made(&mut self, helper: Helper, from: usize, count: usize, more: &[usize], span: Option<Span>, to: Spot) -> Op {
        let mut args = vec![self.address(self.place(from)), self.num(count)];
        for number in more {
            args.push(self.num(*number));
        }
        args.extend(span.map(|span| self.span(span)));
        args.push(self.address(to));
        if span.is_some() {
            self.attempt(helper, &args);
        } else {
            self.help(helper, &args);
        }
        self.forget(from);
        Op::There
    }

    fn number(&mut self, text: &str, negative: bool, span: Span, to: Spot) -> Op {
        let whole = || text.parse::<i128>().ok().map(|n| if negative { -n } else { n });
        match self.note(span) {
            Some(Ty::Int) if let Some(n) = whole().and_then(|n| i64::try_from(n).ok()) => Op::In(Kind::Int, self.int(n)),
            Some(Ty::Float) if let Ok(n) = text.parse::<f64>() => Op::In(Kind::Float, self.b.ins().f64const(if negative { -n } else { n })),
            Some(ty) => match (Kind::of(ty), whole().and_then(|n| i64::try_from(n).ok())) {
                (Some(kind @ Kind::Sized(i)), Some(n)) if (SIZED[i as usize].1..=SIZED[i as usize].2).contains(&n.into()) => Op::In(kind, self.int(n)),
                _ => self.any_number(text, negative, ty, span, to),
            },
            None => self.any_number(text, negative, &Ty::Int, span, to),
        }
    }

    fn any_number(&mut self, text: &str, negative: bool, ty: &Ty, span: Span, to: Spot) -> Op {
        if *ty == Ty::Decimal
            && let Some(number) = Decimal::parse(text)
            && let Some(number) = if negative { number.negate() } else { Some(number) }
        {
            let all = &mut self.unit.image.decimals;
            let place = all.iter().position(|n| *n == number).unwrap_or_else(|| {
                all.push(number);
                all.len() - 1
            });
            let args = [self.num(place), self.address(to)];
            self.help(Helper::decimal, &args);
            return Op::There;
        }
        let (text, ty) = (self.unit.text(text), self.unit.ty(ty));
        let kinds = self.b.use_var(self.kinds);
        let args = [self.num(text), self.int(negative.into()), self.num(ty), self.span(span), kinds, self.address(to)];
        self.attempt(Helper::number, &args);
        Op::There
    }

    fn text(&mut self, parts: &'a [StrPart], to: Spot) -> Op {
        let holes = || parts.iter().filter_map(|p| if let StrPart::Expr(e) = p { Some(e) } else { None });
        if holes().next().is_none() {
            let text: String = parts.iter().map(|p| if let StrPart::Text(text) = p { text.as_str() } else { "" }).collect();
            let text = self.unit.text(&text);
            let args = [self.num(text), self.address(to)];
            self.help(Helper::literal, &args);
            return Op::There;
        }
        let from = self.evals(holes());
        self.unit.image.templates.push(parts.iter().map(|p| if let StrPart::Text(text) = p { Some(text.clone()) } else { None }).collect());
        let template = self.unit.image.templates.len() - 1;
        let args = [self.num(template), self.address(self.place(from)), self.address(to)];
        self.help(Helper::text, &args);
        self.forget(from);
        Op::There
    }

    fn with(&mut self, object: &'a Expr, fields: &'a [(Vec<Name>, Expr)], span: Span, to: Spot) -> Op {
        let place = self.eval_new(object);
        self.mark(place, true);
        let paths = fields.iter().map(|(path, _)| path.iter().map(|n| n.text.clone()).collect()).collect();
        self.unit.image.changes.push(paths);
        let changes = self.unit.image.changes.len() - 1;
        for (i, (_, value)) in fields.iter().enumerate() {
            let value = self.eval_new(value);
            let args = [self.address(self.place(place)), self.num(changes), self.num(i), self.address(self.place(value)), self.span(span)];
            self.attempt(Helper::change, &args);
            self.forget(value);
        }
        if !self.unit.program.data_rules.is_empty() {
            let args = [self.address(self.place(place)), self.num(changes)];
            self.attempt(Helper::changed, &args);
        }
        self.shift(self.place(place), to);
        self.forget(place);
        Op::There
    }

    fn fallback(&mut self, value: &'a Expr, fallback: &'a Expr, to: Spot) -> Op {
        let op = self.eval(value, to);
        if !matches!(op, Op::There) {
            return op;
        }
        let is_none = self.has_tag(to, tag::NONE);
        let (none, next) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(is_none, none, &[], next, &[]);
        self.b.switch_to_block(none);
        let op = self.eval(fallback, to);
        self.store(op, to);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        Op::There
    }

    fn caught(&mut self, value: &'a Expr, error: Option<&'a str>, to: Spot, instead: impl FnOnce(&mut Self) -> Op) -> Op {
        self.catch(
            |gen_| {
                let op = gen_.eval(value, to);
                gen_.store(op, to);
                Op::There
            },
            |gen_| {
                let place = gen_.push();
                let at = if error.is_some() { gen_.address(gen_.place(place)) } else { gen_.int(0) };
                let is_error = gen_.help(Helper::caught, &[at]);
                let (goes_on, stops) = (gen_.b.create_block(), gen_.b.create_block());
                gen_.b.ins().brif(is_error, goes_on, &[], stops, &[]);
                gen_.b.switch_to_block(stops);
                gen_.exit(Exit::Stop);
                gen_.b.switch_to_block(goes_on);
                let names = gen_.locals.len();
                if let Some(error) = error {
                    gen_.declare(error, Op::There, place);
                }
                let op = instead(gen_);
                gen_.store(op, to);
                gen_.locals.truncate(names);
                gen_.release(place);
            },
        )
    }

    /// Goes through the code of an `if`, `match` or block, and calls `each` for the part that runs in each case: an
    /// expression, or a block.
    pub fn branches(&mut self, expr: &'a Expr, to: Option<Spot>, each: &mut dyn FnMut(&mut Self, &'a Expr, Option<&'a Block>) -> Op) -> Op {
        let inside = |gen_: &mut Self, block: &'a Block, each: &mut dyn FnMut(&mut Self, &'a Expr, Option<&'a Block>) -> Op| {
            if to.is_some() {
                each(gen_, expr, Some(block));
            } else {
                gen_.discard_stmts(block.stmts.iter().collect());
            }
        };
        match &expr.kind {
            ExprKind::If { name, condition, then, otherwise } => {
                let (yes, no, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
                let (names, depth) = (self.locals.len(), self.depth);
                self.holds(name.as_ref(), condition, yes, no);
                inside(self, then, each);
                self.locals.truncate(names);
                self.release(depth);
                self.b.ins().jump(next, &[]);
                self.b.switch_to_block(no);
                match otherwise {
                    Some(otherwise) => {
                        each(self, otherwise, None);
                    }
                    None => {
                        if let Some(to) = to {
                            self.store(Op::Void, to);
                        }
                    }
                }
                self.b.ins().jump(next, &[]);
                self.b.switch_to_block(next);
            }
            ExprKind::Match { value, arms } => {
                self.each_arm(value, arms, expr.span, &mut |gen_, body| {
                    each(gen_, body, None);
                });
            }
            ExprKind::Block(block) | ExprKind::Unsafe(block) => inside(self, block, each),
            _ => unreachable!("only code with branches comes here"),
        }
        Op::There
    }

    /// Tests a condition, and goes on in the code for `yes`. With a name, that is when there is a value, which then gets the
    /// name. On the way to `no`, nothing of it is left.
    pub fn holds(&mut self, name: Option<&'a Name>, condition: &'a Expr, yes: cranelift_codegen::ir::Block, no: cranelift_codegen::ir::Block) {
        let Some(name) = name else {
            let holds = self.condition(condition);
            self.b.ins().brif(holds, yes, &[], no, &[]);
            self.b.switch_to_block(yes);
            return;
        };
        let place = self.eval_new(condition);
        let is_none = self.has_tag(self.place(place), tag::NONE);
        self.b.ins().brif(is_none, no, &[], yes, &[]);
        self.b.switch_to_block(yes);
        self.declare(&name.text, Op::There, place);
    }

    fn closure(&mut self, params: &'a [Name], body: &'a Body, span: Span, to: Spot) -> Op {
        let program = self.unit.program;
        let uses = program.captures.get(&span).expect("the checker notes what each closure uses");
        let first = self.depth;
        let mut held = Vec::new();
        let assigned = super::body::scan::assigned(body).into_iter().filter(|name| !uses.names.iter().any(|n| n == name) && !params.iter().any(|p| p.text == *name));
        for name in uses.names.iter().map(String::as_str).chain(assigned) {
            let Some(local) = self.local(name).cloned() else { continue };
            let place = self.push();
            let spot = self.place(place);
            let is_cell = matches!(local.storage, Storage::Spot(_, true));
            match local.storage {
                Storage::Register(variable, kind) => {
                    let value = self.b.use_var(variable);
                    self.store(Op::In(kind, value), spot);
                }
                Storage::Spot(from, _) => self.copy(from, spot),
            }
            self.mark(place, true);
            held.push(Held { name: local.name, is_cell, is_scope: local.is_scope });
        }
        let this = self.this.clone().filter(|_| uses.this);
        if let Some((from, _)) = &this {
            let place = self.push();
            self.copy(*from, self.place(place));
            self.mark(place, true);
        }
        let source = match body {
            Body::Expr(value) => Source_::Expr(value),
            Body::Block(block) => Source_::Block(block),
        };
        let code = self.unit.reserve(params.len());
        self.unit.jobs.push_back(Job {
            code,
            source,
            params: params.iter().map(|p| (p.text.as_str(), None)).collect(),
            this: this.as_ref().and_then(|(_, ty)| ty.clone()),
            function: None,
            is_body: true,
            held,
            holds_this: this.is_some(),
            is_closure: true,
            borrows: false,
        });
        let kinds = self.b.use_var(self.kinds);
        let args = [self.num(code as usize), self.address(self.place(first)), self.num(self.depth - first), kinds, self.address(to)];
        self.help(Helper::closure, &args);
        self.forget(first);
        Op::There
    }

    // ------------------------------------------------------------ Calculation

    fn negative(&mut self, value: &'a Expr, span: Span, to: Spot) -> Op {
        if let ExprKind::Int(text) = &value.kind {
            return self.number(text, true, span, to);
        }
        match self.kind(value) {
            Some(Kind::Float) => {
                let value = self.eval_kind(value, Kind::Float);
                Op::In(Kind::Float, self.b.ins().fneg(value))
            }
            Some(kind @ (Kind::Int | Kind::Sized(_))) => {
                let value = self.eval_kind(value, kind);
                let zero = self.int(0);
                self.whole_numbers(BinaryOp::Sub, kind, zero, value, span, to)
            }
            _ => {
                let depth = self.depth;
                let value = self.object(value, &[]);
                let args = [self.address(value.at), self.span(span), self.address(to)];
                self.attempt(Helper::negate, &args);
                self.release(depth);
                Op::There
            }
        }
    }

    fn binary(&mut self, op: BinaryOp, left: &'a Expr, right: &'a Expr, span: Span, to: Spot) -> Op {
        use BinaryOp::*;
        match op {
            And | Or => {
                let result = self.b.declare_var(types::I8);
                let first = self.condition(left);
                self.b.def_var(result, first);
                let (more, next) = (self.b.create_block(), self.b.create_block());
                if op == And { self.b.ins().brif(first, more, &[], next, &[]) } else { self.b.ins().brif(first, next, &[], more, &[]) };
                self.b.switch_to_block(more);
                let second = self.condition(right);
                self.b.def_var(result, second);
                self.b.ins().jump(next, &[]);
                self.b.switch_to_block(next);
                Op::In(Kind::Bool, self.b.use_var(result))
            }
            Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual => {
                let depth = self.depth;
                let (holds, _) = self.comparison(op, left, right, span);
                self.release(depth);
                Op::In(Kind::Bool, holds)
            }
            _ => match (self.kind(left), self.kind(right)) {
                (Some(kind @ (Kind::Int | Kind::Sized(_))), Some(other)) if kind == other => {
                    let (a, b) = (self.eval_kind(left, kind), self.eval_kind(right, kind));
                    self.whole_numbers(op, kind, a, b, span, to)
                }
                (Some(Kind::Float), Some(Kind::Float)) if matches!(op, Add | Sub | Mul | Div) => {
                    let (a, b) = (self.eval_kind(left, Kind::Float), self.eval_kind(right, Kind::Float));
                    Op::In(
                        Kind::Float,
                        match op {
                            Add => self.b.ins().fadd(a, b),
                            Sub => self.b.ins().fsub(a, b),
                            Mul => self.b.ins().fmul(a, b),
                            _ => self.b.ins().fdiv(a, b),
                        },
                    )
                }
                _ => {
                    let a = self.eval_new(left);
                    let b = self.object(right, &[]);
                    let args = [self.int(operator(Some(op))), self.address(self.place(a)), self.address(b.at), self.span(span), self.address(to)];
                    self.attempt(Helper::calculate, &args);
                    self.mark(a, false);
                    self.release(a);
                    Op::There
                }
            },
        }
    }

    /// Calculates with two `Int`s, or two sized numbers of the same type. What does not fit, and a division by zero, goes to the runtime, which says so.
    pub fn whole_numbers(&mut self, op: BinaryOp, kind: Kind, a: Ssa, b: Ssa, span: Span, to: Spot) -> Op {
        use BinaryOp::*;
        let bounds = if let Kind::Sized(i) = kind { Some((i, SIZED[i as usize].1 as i64, SIZED[i as usize].2 as i64)) } else { None };
        let (value, is_odd) = match op {
            // The runtime knows where each type starts again.
            AddWrap | SubWrap | MulWrap if bounds.is_some() => (a, self.b.ins().iconst(types::I8, 1)),
            AddWrap => return Op::In(Kind::Int, self.b.ins().iadd(a, b)),
            SubWrap => return Op::In(Kind::Int, self.b.ins().isub(a, b)),
            MulWrap => return Op::In(Kind::Int, self.b.ins().imul(a, b)),
            Add => self.b.ins().sadd_overflow(a, b),
            Sub => self.b.ins().ssub_overflow(a, b),
            Mul => self.b.ins().smul_overflow(a, b),
            // Dividing by 0 or -1 is not always possible.
            _ => {
                let next = self.b.ins().iadd_imm_s(b, 1);
                (b, self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, next, 2))
            }
        };
        let is_odd = match bounds {
            Some((_, low, high)) if matches!(op, Add | Sub | Mul) => {
                let (low, high) = (self.int(low), self.int(high));
                let is_low = self.b.ins().icmp(IntCC::SignedLessThan, value, low);
                let is_high = self.b.ins().icmp(IntCC::SignedGreaterThan, value, high);
                let is_outside = self.b.ins().bor(is_low, is_high);
                self.b.ins().bor(is_odd, is_outside)
            }
            _ => is_odd,
        };
        let result = self.b.declare_var(types::I64);
        let (odd, normal, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(odd);
        self.b.ins().brif(is_odd, odd, &[], normal, &[]);
        self.b.switch_to_block(odd);
        let (number, span, at) = (self.int(operator(Some(op))), self.span(span), self.address(to));
        if let Some((i, ..)) = bounds {
            let i = self.int(i.into());
            self.attempt(Helper::calculate_sized, &[number, i, a, b, span, at]);
        } else {
            self.attempt(Helper::calculate_ints, &[number, a, b, span, at]);
        }
        let found = self.load(types::I64, to, if bounds.is_some() { SIZED_AT } else { HELD_AT });
        self.b.def_var(result, found);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(normal);
        let value = match op {
            Div => self.b.ins().sdiv(a, b),
            Rem => self.b.ins().srem(a, b),
            _ => value,
        };
        self.b.def_var(result, value);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        Op::In(kind, self.b.use_var(result))
    }

    /// Compares two values. Also gives where they are, for messages. Their places are still there afterwards.
    pub fn comparison(&mut self, op: BinaryOp, left: &'a Expr, right: &'a Expr, span: Span) -> (Ssa, [Op; 2]) {
        use BinaryOp::*;
        if let (Some(a), Some(b)) = (self.kind(left), self.kind(right))
            && a == b
            && (a != Kind::Bool || matches!(op, Equal | NotEqual))
        {
            let (a_value, b_value) = (self.eval_kind(left, a), self.eval_kind(right, b));
            let holds = if a == Kind::Float {
                let how = match op {
                    Equal => FloatCC::Equal,
                    NotEqual => FloatCC::NotEqual,
                    Less => FloatCC::LessThan,
                    LessEqual => FloatCC::LessThanOrEqual,
                    Greater => FloatCC::GreaterThan,
                    _ => FloatCC::GreaterThanOrEqual,
                };
                self.b.ins().fcmp(how, a_value, b_value)
            } else {
                let how = match op {
                    Equal => IntCC::Equal,
                    NotEqual => IntCC::NotEqual,
                    Less => IntCC::SignedLessThan,
                    LessEqual => IntCC::SignedLessThanOrEqual,
                    Greater => IntCC::SignedGreaterThan,
                    _ => IntCC::SignedGreaterThanOrEqual,
                };
                self.b.ins().icmp(how, a_value, b_value)
            };
            return (holds, [Op::In(a, a_value), Op::In(b, b_value)]);
        }
        let (a, b) = (self.object(left, &[right]), self.object(right, &[]));
        let (at_a, at_b) = (self.address(a.at), self.address(b.at));
        let found = match (&left.kind, &right.kind) {
            (ExprKind::None, _) | (_, ExprKind::None) if matches!(op, Equal | NotEqual) => {
                let other = if let ExprKind::None = left.kind { b.at } else { a.at };
                let tag = self.tag(other);
                let how = if op == Equal { IntCC::Equal } else { IntCC::NotEqual };
                self.b.ins().icmp_imm_u(how, tag, i64::from(tag::NONE))
            }
            _ => {
                let args = [self.int(operator(Some(op))), at_a, at_b, self.span(span)];
                let found = self.help(Helper::compare, &args);
                let stopped = self.b.ins().icmp_imm_u(IntCC::Equal, found, 2);
                self.stop_if(stopped);
                self.b.ins().ireduce(types::I8, found)
            }
        };
        // Addresses stand for the values here.
        (found, [Op::In(Kind::Int, at_a), Op::In(Kind::Int, at_b)])
    }

    pub fn assert(&mut self, value: &'a Expr) {
        use BinaryOp::*;
        let depth = self.depth;
        let (next, wrong) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(wrong);
        if let ExprKind::Binary { op: op @ (Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual), left, right } = &value.kind {
            let in_registers = self.kind(left).is_some() && self.kind(left) == self.kind(right) && (self.kind(left) != Some(Kind::Bool) || matches!(op, Equal | NotEqual));
            let (holds, sides) = self.comparison(*op, left, right, value.span);
            self.b.ins().brif(holds, next, &[], wrong, &[]);
            self.b.switch_to_block(wrong);
            let before = self.depth;
            let [a, b] = sides.map(|side| match side {
                Op::In(_, at) if !in_registers => at,
                side => {
                    let spot = self.placed(side);
                    self.address(spot)
                }
            });
            let args = [a, b, self.span(value.span)];
            self.help(Helper::untrue_comparison, &args);
            self.exit(Exit::Stop);
            self.forget(before);
        } else {
            let holds = self.condition(value);
            self.b.ins().brif(holds, next, &[], wrong, &[]);
            self.b.switch_to_block(wrong);
            let span = self.span(value.span);
            self.help(Helper::untrue, &[span]);
            self.exit(Exit::Stop);
        }
        self.b.switch_to_block(next);
        self.release(depth);
    }

    // ------------------------------------------------------------ Names

    fn named(&mut self, name: &'a str, expr: &'a Expr, to: Spot) -> Op {
        let span = expr.span;
        let program = self.unit.program;
        match program.globals.get(&span) {
            Some(Global::Constant(id)) => {
                let value = program.constants[*id];
                if let (ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Bool(_), Some(_)) = (&value.kind, self.note(value.span).and_then(Kind::of).or((matches!(value.kind, ExprKind::Bool(_))).then_some(Kind::Bool))) {
                    return self.eval(value, to);
                }
                let name = self.name(name);
                let args = [self.num(*id), name, self.span(span), self.address(to)];
                self.attempt(Helper::constant, &args);
                return Op::There;
            }
            Some(Global::Function(id)) => return self.function_value(*id, None, to),
            _ => {}
        }
        if let Some(local) = self.local(name) {
            let storage = local.storage;
            return self.read_local(storage, self.kind(expr), to, span);
        }
        if let Some(op) = self.own_member(name, span, to) {
            return op;
        }
        let Some(_) = library("Global", name) else { panic!("the checker found `{name}`, but the code generator does not") };
        self.library_value("Global", name, None, self.note(span), to)
    }

    fn function_value(&mut self, id: usize, this: Option<Spot>, to: Spot) -> Op {
        let this = self.address_or_none(this);
        let args = [self.num(id), this, self.address(to)];
        self.help(Helper::function, &args);
        Op::There
    }

    fn library_value(&mut self, group: &str, name: &str, this: Option<Spot>, ty: Option<&Ty>, to: Spot) -> Op {
        let function = self.unit.library_function(group, name, ty);
        let this = self.address_or_none(this);
        let kinds = self.b.use_var(self.kinds);
        let args = [self.num(function), this, kinds, self.address(to)];
        self.help(Helper::library_value, &args);
        Op::There
    }

    /// Something of `self` that is named without it.
    fn own_member(&mut self, name: &'a str, span: Span, to: Spot) -> Option<Op> {
        let (this, ty) = self.this.clone()?;
        let has_target = matches!(self.unit.program.targets.get(&span), Some(Target::Attached(_) | Target::Trait(_)));
        let is_library = self.unit.program.globals.get(&span) == Some(&Global::Own);
        if has_target || is_library || self.has_part(ty.as_ref()?, name) { Some(self.member_of(this, ty.as_ref(), name, span, to)) } else { None }
    }

    /// Whether values of a type hold something with this name themselves.
    fn has_part(&self, ty: &Ty, name: &str) -> bool {
        let Some(id) = ty.id() else { return matches!(ty, Ty::Entry(..)) && matches!(name, "key" | "value") };
        match &self.unit.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields.iter().any(|f| f.name == name),
            TypeKindInfo::Entity(_) => name == "id" || self.unit.image.shapes.get(&id).is_some_and(|s| s.parts.contains_key(name)),
            TypeKindInfo::Distinct(_) => name == "value",
            _ => false,
        }
    }

    /// The place of a field in `data` or an entity.
    pub fn field_of(&self, ty: &Ty, name: &str) -> Option<usize> {
        let id = ty.present().id()?;
        match &self.unit.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields.iter().position(|f| f.name == name),
            TypeKindInfo::Entity(_) => match self.unit.image.shapes.get(&id)?.parts.get(name)? {
                Part::Field(i) => Some(*i),
                _ => None,
            },
            _ => None,
        }
    }

    /// `object.name`, which is not called.
    fn member_of(&mut self, object: Spot, ty: Option<&Ty>, name: &'a str, span: Span, to: Spot) -> Op {
        let program = self.unit.program;
        match program.targets.get(&span) {
            Some(Target::Attached(owner)) => match self.unit.attached.get(owner).and_then(|m| m.get(name)).copied() {
                Some(Attachment::Computed(code)) => {
                    let (kinds, none) = (self.kinds_at(span), self.int(0));
                    let args = [self.address(object), self.span(span)];
                    self.enter(code, none, args[0], kinds, args[1], to);
                    return Op::There;
                }
                Some(Attachment::Function(id)) => return self.function_value(id, Some(object), to),
                None => {}
            },
            Some(Target::Trait(function)) => {
                let id = self.implementation(function, object, span);
                let this = self.address(object);
                let to = self.address(to);
                self.help(Helper::function, &[id, this, to]);
                return Op::There;
            }
            _ => {}
        }
        if let Some(function) = program.library.get(&span) {
            let group = group_of_function(function);
            let ty = self.note(span);
            if has_attribute(function, "property") {
                if name == "length"
                    && let Some(op) = self.length(object, group, span, to)
                {
                    return op;
                }
                return self.call_library(group, name, Some(Object { at: object, own: None }), None, ty, span, to);
            }
            return self.library_value(group, name, Some(object), ty, to);
        }
        if let Some(field) = ty.and_then(|ty| self.field_of(ty, name)) {
            let args = [self.address(object), self.num(field), self.span(span), self.address(to)];
            self.attempt(Helper::part, &args);
            return Op::There;
        }
        let name = self.name(name);
        let args = [self.address(object), name, self.span(span), self.address(to)];
        self.attempt(Helper::member, &args);
        Op::There
    }

    /// The length of something that usually has one that is quick to find.
    fn length(&mut self, object: Spot, group: &str, span: Span, to: Spot) -> Option<Op> {
        if !matches!(group, "List" | "Buffer" | "Map" | "Set") {
            return None;
        }
        let at = self.address(object);
        let length = self.help(Helper::length, &[at]);
        let result = self.b.declare_var(types::I64);
        self.b.def_var(result, length);
        let is_other = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, length, 0);
        let (other, next) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(other);
        self.b.ins().brif(is_other, other, &[], next, &[]);
        self.b.switch_to_block(other);
        self.call_library(group, "length", Some(Object { at: object, own: None }), None, None, span, to);
        let length = self.unbox(to, Kind::Int, Some(span));
        self.b.def_var(result, length);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        Some(Op::In(Kind::Int, self.b.use_var(result)))
    }

    /// Which function a trait's function stands for.
    fn implementation(&mut self, function: &Function, this: Spot, span: Span) -> Ssa {
        let function = self.unit.trait_function(function);
        let args = [self.num(function as usize), self.address(this), self.span(span)];
        let found = self.help(Helper::implementation, &args);
        let failed = self.b.ins().icmp_imm_u(IntCC::Equal, found, 0);
        self.stop_if(failed);
        self.b.ins().iadd_imm_s(found, -1)
    }

    /// What number types the type parameters of what is called here stand for.
    fn kinds_at(&mut self, span: Span) -> Ssa {
        let Some(all) = self.unit.program.kinds.get(&span).filter(|all| !all.is_empty()) else { return self.int(0) };
        let all = all.iter().map(|(name, ty)| (self.unit.name(name) as u32, ty.clone())).collect();
        self.unit.image.kinds.push(all);
        let site = self.num(self.unit.image.kinds.len() - 1);
        let kinds = self.b.use_var(self.kinds);
        self.help(Helper::kinds_at, &[site, kinds])
    }

    // ------------------------------------------------------------ Members, indexes and calls

    /// `a?.b.c`, which as a whole is `none` if `?.` finds nothing.
    fn whole_chain(&mut self, expr: &'a Expr, to: Spot) -> Op {
        if !can_stop(expr) {
            return self.chain(expr, to);
        }
        let (none, next) = (self.b.create_block(), self.b.create_block());
        self.stops.push((none, self.depth));
        let op = self.chain(expr, to);
        self.store(op, to);
        self.b.ins().jump(next, &[]);
        self.stops.pop();
        self.b.switch_to_block(none);
        self.set_tag(to, tag::NONE);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        Op::There
    }

    fn chain(&mut self, expr: &'a Expr, to: Spot) -> Op {
        match &expr.kind {
            ExprKind::Member { object, name, optional } => {
                if let Some(op) = self.static_member(object, name, None, expr.span, to) {
                    return op;
                }
                let depth = self.depth;
                let value = self.receiver(object, *optional, &[]);
                let op = self.member_of(value.at, self.ty(object).map(Ty::present), &name.text, name.span, to);
                self.release(depth);
                op
            }
            ExprKind::Index { object, index } => {
                let depth = self.depth;
                let value = self.receiver(object, false, &[index]);
                if let ExprKind::Range { start, end, inclusive } = &index.kind {
                    let mut bound = |bound: &'a Option<Box<Expr>>| match bound {
                        Some(bound) => {
                            let place = self.eval_new(bound);
                            self.address(self.place(place))
                        }
                        None => self.int(0),
                    };
                    let (start, end) = (bound(start), bound(end));
                    let args = [self.address(value.at), start, end, self.int((*inclusive).into()), self.span(index.span), self.address(to)];
                    self.attempt(Helper::slice, &args);
                } else if self.kind(index) == Some(Kind::Int) && matches!(self.ty(object), Some(Ty::List(_) | Ty::Buffer(_))) {
                    let index_value = self.eval_kind(index, Kind::Int);
                    let args = [self.address(value.at), index_value, self.span(index.span), self.address(to)];
                    self.attempt(Helper::index_int, &args);
                } else {
                    let at = self.object(index, &[]);
                    let args = [self.address(value.at), self.address(at.at), self.span(index.span), self.address(to)];
                    self.attempt(Helper::index, &args);
                }
                self.release(depth);
                Op::There
            }
            ExprKind::Call { function, args, .. } => self.call(function, args, expr, to),
            _ => self.eval(expr, to),
        }
    }

    /// The value before a `.`, `?.` or `[`. `before` runs before it is used.
    fn receiver(&mut self, object: &'a Expr, optional: bool, before: &[&'a Expr]) -> Object {
        let found = match &object.kind {
            ExprKind::Member { .. } | ExprKind::Index { .. } | ExprKind::Call { .. } => {
                let place = self.push();
                let spot = self.place(place);
                let op = self.chain(object, spot);
                self.store(op, spot);
                self.mark(place, matches!(op, Op::There));
                Object { at: spot, own: Some(place) }
            }
            _ => self.object(object, before),
        };
        if optional {
            let (none, depth) = *self.stops.last().expect("`can_stop` finds every `?.`");
            let is_none = self.has_tag(found.at, tag::NONE);
            let (leaves, next) = (self.b.create_block(), self.b.create_block());
            self.b.ins().brif(is_none, leaves, &[], next, &[]);
            self.b.switch_to_block(leaves);
            self.drop_live(depth);
            self.b.ins().jump(none, &[]);
            self.b.switch_to_block(next);
        }
        found
    }

    /// `Shape.Circle`, `Int.max`, `Int.parse(...)` or `fs.read_text(...)`.
    fn static_member(&mut self, object: &'a Expr, name: &'a Name, args: Option<&'a [Arg]>, span: Span, to: Spot) -> Option<Op> {
        let ExprKind::Name(first) = &object.kind else { return None };
        if self.local(first).is_some() {
            return None;
        }
        let program = self.unit.program;
        if let Some((_, group)) = MODULES.iter().find(|(n, _)| n == first) {
            if program.globals.contains_key(&object.span) {
                return None;
            }
            let function = library(group, &name.text).expect("the checker found it");
            let ty = self.note(name.span);
            if args.is_none() && !has_attribute(function, "property") {
                return Some(self.library_value(group, &name.text, None, ty, to));
            }
            return Some(self.call_library(group, &name.text, None, args.map(|args| (args, function.params.as_slice())), ty, span, to));
        }
        let list = args.unwrap_or(&[]);
        if let Some(id) = self.unit.type_at(object.span) {
            return match &program.types[id].kind {
                TypeKindInfo::Enum(all) => {
                    let variant = all.iter().position(|(n, _)| *n == name.text).expect("the checker found it");
                    Some(self.build_variant(id, variant, list, to))
                }
                TypeKindInfo::Entity(info) if info.is_store && name.text == "in_memory" => {
                    let from = self.depth;
                    let args = [self.num(id), self.address(self.place(from)), self.int(0), self.span(span), self.address(to)];
                    // It has no fields from outside, so the address is not used.
                    self.high = self.high.max(from + 1);
                    self.attempt(Helper::entity, &args);
                    Some(Op::There)
                }
                TypeKindInfo::Entity(info) if info.is_store => {
                    let depth = self.depth;
                    let path = self.object(&list[0].value, &[]);
                    let args = [self.num(id), self.address(path.at), self.span(span), self.address(to)];
                    self.attempt(Helper::open_store, &args);
                    self.release(depth);
                    Some(Op::There)
                }
                // A constant may be a single capital, like a type.
                _ => None,
            };
        }
        let is_sized = SIZED.iter().any(|(n, ..)| n == first);
        if !is_sized && !["Int", "Float", "Decimal", "Date", "Duration", "Instant"].contains(&first.as_str()) {
            return None;
        }
        match (first.as_str(), name.text.as_str()) {
            ("Int", "max") => return Some(Op::In(Kind::Int, self.int(i64::MAX))),
            ("Int", "min") => return Some(Op::In(Kind::Int, self.int(i64::MIN))),
            _ => {}
        }
        let depth = self.depth;
        let arg = match list {
            [arg] => {
                let place = self.eval_new(&arg.value);
                self.address(self.place(place))
            }
            _ => self.int(0),
        };
        let (first, member) = (self.name(first), self.name(&name.text));
        let args = [first, member, arg, self.span(span), self.address(to)];
        self.attempt(Helper::built_in, &args);
        self.release(depth);
        Some(Op::There)
    }

    /// `.Circle(2.0)`, with the enum left out.
    fn short_variant(&mut self, span: Span, name: &Name, args: &'a [Arg], to: Spot) -> Op {
        let id = self.note(span).and_then(|ty| ty.present().id()).expect("the checker notes the type of a short variant");
        let TypeKindInfo::Enum(all) = &self.unit.program.types[id].kind else { unreachable!("only an enum has variants") };
        let variant = all.iter().position(|(n, _)| *n == name.text).expect("the checker found it");
        self.build_variant(id, variant, args, to)
    }

    fn build_variant(&mut self, id: usize, variant: usize, args: &'a [Arg], to: Spot) -> Op {
        let TypeKindInfo::Enum(all) = &self.unit.program.types[id].kind else { unreachable!("only an enum has variants") };
        let names: Vec<&str> = all[variant].1.iter().map(|f| f.name.as_str()).collect();
        let header = self.unit.variants.get(&id).map(|all| all[variant].fields.as_slice());
        let from = self.fields(args, &names, header);
        let args = [self.num(id), self.num(variant), self.address(self.place(from)), self.num(names.len()), self.address(to)];
        self.high = self.high.max(from + 1);
        self.help(Helper::variant, &args);
        self.forget(from);
        Op::There
    }

    /// The values for the fields of something that is made, in places next to each other. Without a header, which a type
    /// that is not in the source lacks, what is missing is `none`.
    fn fields(&mut self, args: &'a [Arg], names: &[&str], header: Option<&'a [Param]>) -> usize {
        let from = self.depth;
        for _ in names {
            self.push();
        }
        let given = self.arguments(args, names, from);
        for i in (0..names.len()).filter(|i| !given[*i]) {
            let spot = self.place(from + i);
            match header.map(|h| &h[i]) {
                Some(Param { default: Some(default), .. }) => self.default(default, None, None, spot),
                _ => self.set_tag(spot, tag::NONE),
            }
            self.mark(from + i, true);
        }
        from
    }

    /// Runs the arguments in the order they are written, and puts each in its parameter's place. Gives which are there.
    fn arguments(&mut self, args: &'a [Arg], names: &[&str], from: usize) -> Vec<bool> {
        let mut given = vec![false; names.len()];
        for (i, arg) in args.iter().enumerate() {
            let index = match &arg.label {
                Some(label) => names.iter().position(|n| *n == label.text),
                None => Some(i),
            };
            match index.filter(|i| *i < names.len()) {
                Some(index) => {
                    self.eval_into(&arg.value, from + index);
                    given[index] = true;
                }
                None => self.discard(&arg.value),
            }
        }
        given
    }

    /// Works out the default of a parameter, which can use the value that the function belongs to.
    fn default(&mut self, default: &'a Expr, this: Option<(Ssa, Option<&Ty>)>, kinds: Option<Ssa>, to: Spot) {
        if matches!(default.kind, ExprKind::Int(_) | ExprKind::Bool(_) | ExprKind::None) && !matches!(self.note(default.span), Some(Ty::Param(_))) {
            let op = self.eval(default, to);
            return self.store(op, to);
        }
        let code = self.unit.expr_code(default, this.and_then(|(_, ty)| ty));
        let none = self.int(0);
        let span = self.span(default.span);
        self.enter(code, none, this.map_or(none, |(at, _)| at), kinds.unwrap_or(none), span, to);
    }

    // ------------------------------------------------------------ Calls

    fn call(&mut self, function: &'a Expr, args: &'a [Arg], expr: &'a Expr, to: Spot) -> Op {
        let (span, program) = (expr.span, self.unit.program);
        if program.tails.contains(&span)
            && let Some(id) = self.function
        {
            return self.call_again(id, args, span);
        }
        if program.embeds.contains(&span) {
            let path = expr.embedded().expect("the checker asks for a path that is written out");
            let Some(Ok(bytes)) = self.unit.sources.files.get(path) else { unreachable!("the checker found the file") };
            let is_text = matches!(&function.kind, ExprKind::Name(name) if name == "embed_text");
            self.unit.image.embedded.push((bytes.clone(), is_text));
            let args = [self.num(self.unit.image.embedded.len() - 1), self.address(to)];
            self.help(Helper::embedded, &args);
            return Op::There;
        }
        match &function.kind {
            ExprKind::Variant(name) => return self.short_variant(function.span, name, args, to),
            ExprKind::Name(name) if self.local(name).is_none() => {
                if let Some(op) = self.call_name(name, function, args, span, to) {
                    return op;
                }
            }
            ExprKind::Member { object, name, optional } => return self.call_member(object, name, *optional, args, expr, to),
            _ => {}
        }
        let depth = self.depth;
        let all: Vec<&Expr> = args.iter().map(|a| &a.value).collect();
        let function = self.object(function, &all);
        let op = self.call_found(function.at, args, span, to);
        self.release(depth);
        op
    }

    /// A call of something with a name that is not a variable here. Gives none if its value has to be called.
    fn call_name(&mut self, name: &'a str, function: &'a Expr, args: &'a [Arg], span: Span, to: Spot) -> Option<Op> {
        let program = self.unit.program;
        let global = program.globals.get(&function.span);
        match (name, args) {
            ("Date", _) => return Some(self.make_date(args, span, to)),
            ("Buffer", _) => {
                let depth = self.depth;
                let from = match args {
                    [arg] => {
                        let place = self.eval_new(&arg.value);
                        self.address(self.place(place))
                    }
                    _ => self.int(0),
                };
                let to = self.address(to);
                self.help(Helper::buffer, &[from, to]);
                self.forget(depth);
                return Some(Op::There);
            }
            // A type of the program can have one of these names.
            ("Limit", [arg]) if global.is_none() => {
                let most = self.eval_kind(&arg.value, Kind::Int);
                let args = [most, self.span(span), self.address(to)];
                self.attempt(Helper::limit, &args);
                return Some(Op::There);
            }
            ("SharedMap", []) if global.is_none() => {
                let to = self.address(to);
                self.help(Helper::shared_map, &[to]);
                return Some(Op::There);
            }
            ("Mutex" | "Atomic", [arg]) => {
                let place = self.eval_new(&arg.value);
                let args = [self.address(self.place(place)), self.int((name == "Mutex").into()), self.span(span), self.address(to)];
                self.attempt(Helper::shared, &args);
                self.forget(place);
                return Some(Op::There);
            }
            _ => {}
        }
        match global {
            Some(Global::Type(id)) => return Some(self.make(*id, args, span, to)),
            Some(Global::Function(id)) => return Some(self.call_function(*id, None, None, args, span, to)),
            _ => {}
        }
        if let Some((this, ty)) = self.this.clone() {
            if let Some(op) = self.call_target(this, ty.as_ref(), name, function.span, args, span, to) {
                return Some(op);
            }
            if let (Some(Global::Own), Some(found)) = (global, program.library.get(&function.span)) {
                let ty = self.note(function.span);
                return Some(self.call_library(group_of_function(found), name, Some(Object { at: this, own: None }), Some((args, &found.params)), ty, span, to));
            }
            if ty.as_ref().is_some_and(|ty| self.has_part(ty, name)) {
                return None;
            }
        }
        let found = library("Global", name)?;
        Some(self.call_library("Global", name, None, Some((args, &found.params)), None, span, to))
    }

    /// Calls the program's own function that a name on a value stands for, if it is one.
    fn call_target(&mut self, this: Spot, ty: Option<&Ty>, name: &str, at: Span, args: &'a [Arg], span: Span, to: Spot) -> Option<Op> {
        match self.unit.program.targets.get(&at)? {
            Target::Attached(owner) => match self.unit.attached.get(owner).and_then(|m| m.get(name)).copied()? {
                Attachment::Function(id) => Some(self.call_function(id, Some((this, ty)), None, args, span, to)),
                Attachment::Computed(_) => None,
            },
            Target::Trait(function) => Some(self.call_function(0, Some((this, ty)), Some(function), args, span, to)),
            Target::Table => None,
        }
    }

    fn call_member(&mut self, object: &'a Expr, name: &'a Name, optional: bool, args: &'a [Arg], expr: &'a Expr, to: Spot) -> Op {
        let (span, program) = (expr.span, self.unit.program);
        if let ExprKind::Name(first) = &object.kind
            && let Some(local) = self.local(first).filter(|l| l.is_scope)
        {
            let Storage::Spot(scope, _) = local.storage else { unreachable!("a scope is never in a register") };
            return self.call_scope(scope, &name.text, args, span, to);
        }
        if let Some(op) = self.static_member(object, name, Some(args), span, to) {
            return op;
        }
        if matches!(program.targets.get(&name.span), Some(Target::Table)) {
            return self.call_table(object, name.text == "add", args, span, to);
        }
        let depth = self.depth;
        let values: Vec<&Expr> = args.iter().map(|a| &a.value).collect();
        let value = self.receiver(object, optional, &values);
        let ty = self.ty(object).map(Ty::present);
        let is_store = |ty: &Ty| ty.id().is_some_and(|id| matches!(&program.types[id].kind, TypeKindInfo::Entity(info) if info.is_store));
        let op = if name.text == "saved" && ty.is_some_and(is_store) {
            let args = [self.address(value.at), self.span(span), self.address(to)];
            self.attempt(Helper::saved, &args);
            Op::There
        } else if let ([arg], true) = (args, program.optionals.contains(&name.span)) {
            self.call_optional(value.at, name.text == "map", &arg.value, span, to)
        } else if let (true, "then" | "partial", [arg]) = (matches!(ty, Some(Ty::Func { .. })) || matches!(object.kind, ExprKind::Closure { .. }), name.text.as_str(), args) {
            let other = self.object(&arg.value, &[]);
            let args = [self.address(value.at), self.address(other.at), self.int((name.text == "then").into()), self.address(to)];
            self.help(Helper::joined, &args);
            Op::There
        } else if let Some(op) = self.call_target(value.at, ty, &name.text, name.span, args, span, to) {
            op
        } else if let Some(function) = program.library.get(&name.span).filter(|f| !has_attribute(f, "property")) {
            let found = self.note(name.span);
            self.call_library(group_of_function(function), &name.text, Some(value), Some((args, &function.params)), found, span, to)
        } else {
            let place = self.push();
            let op = self.member_of(value.at, ty, &name.text, name.span, self.place(place));
            self.store(op, self.place(place));
            self.mark(place, true);
            self.call_found(self.place(place), args, span, to)
        };
        self.release(depth);
        op
    }

    /// `optional.map(f)` and `optional.filter(f)`.
    fn call_optional(&mut self, value: Spot, is_map: bool, function: &'a Expr, span: Span, to: Spot) -> Op {
        let function = self.eval_new(function);
        let given = self.push();
        self.copy(value, self.place(given));
        self.mark(given, true);
        let (some, none, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        let is_none = self.has_tag(value, tag::NONE);
        self.b.ins().brif(is_none, none, &[], some, &[]);
        self.b.switch_to_block(some);
        let found = if is_map { to } else { self.push_spot() };
        let args = [self.address(self.place(function)), self.address(self.place(given)), self.int(1), self.span(span), self.address(found)];
        self.attempt(Helper::call_value, &args);
        if is_map {
            self.b.ins().jump(next, &[]);
        } else {
            let keeps = self.unbox(found, Kind::Bool, Some(span));
            let keep = self.b.create_block();
            self.b.ins().brif(keeps, keep, &[], none, &[]);
            self.b.switch_to_block(keep);
            self.copy(value, to);
            self.b.ins().jump(next, &[]);
        }
        self.b.switch_to_block(none);
        self.set_tag(to, tag::NONE);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
        Op::There
    }

    fn push_spot(&mut self) -> Spot {
        let place = self.push();
        self.place(place)
    }

    /// Calls a value.
    fn call_found(&mut self, function: Spot, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let from = self.evals(args.iter().map(|a| &a.value));
        self.high = self.high.max(from + 1);
        let arguments = [self.address(function), self.address(self.place(from)), self.num(args.len()), self.span(span), self.address(to)];
        self.attempt(Helper::call_value, &arguments);
        // A closure can take fewer than it gets.
        for i in 0..args.len() {
            self.mark(from + i, true);
        }
        self.release(from);
        Op::There
    }

    /// The values for a call of a declared function, with defaults filled in. Gives the first place, and how many there are.
    pub fn call_values(&mut self, params: &'a [Param], this: Option<(Spot, Option<&Ty>)>, args: &'a [Arg], kinds: Option<Ssa>) -> (usize, usize) {
        let from = self.depth;
        for _ in params {
            self.push();
        }
        let names: Vec<&str> = params.iter().map(|p| p.name.text.as_str()).collect();
        let given = self.arguments(args, &names, from);
        for (i, param) in params.iter().enumerate().filter(|(i, _)| !given[*i]) {
            let default = param.default.as_ref().expect("the checker asks for every value without a default");
            let this = this.map(|(spot, ty)| (self.address(spot), ty));
            self.default(default, this, kinds, self.place(from + i));
            self.mark(from + i, true);
        }
        self.high = self.high.max(from + 1);
        (from, params.len())
    }

    /// Calls a declared function, or the one that a trait's function is for this value.
    fn call_function(&mut self, id: usize, this: Option<(Spot, Option<&Ty>)>, promised: Option<&'a Function>, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let program = self.unit.program;
        let info = &program.functions[id];
        let kinds = self.kinds_at(span);
        // Which one it is comes first, and callers through a trait use the trait's parameter names and defaults.
        let found = match (promised, this) {
            (Some(function), Some((this, _))) => Some(self.implementation(function, this, span)),
            _ => None,
        };
        let params = &promised.unwrap_or(info.decl).params;
        let (from, count) = self.call_values(params, this, args, Some(kinds));
        let this = self.address_or_none(this.map(|(spot, _)| spot));
        let (values, at) = (self.address(self.place(from)), self.span(span));
        let is_plain = found.is_none() && info.decl.memo.is_none() && info.action.is_none() && info.foreign.is_none();
        if let (true, Some(code)) = (is_plain, self.unit.image.functions[id].code) {
            self.enter(code, values, this, kinds, at, to);
        } else {
            let arguments = [found.unwrap_or_else(|| self.num(id)), this, values, self.num(count), kinds, at, self.address(to)];
            self.attempt(Helper::call_declared, &arguments);
        }
        // The function has taken them, except for a C function or a `memo` that knew the result.
        for i in 0..count {
            self.mark(from + i, !is_plain);
        }
        self.release(from);
        Op::There
    }

    /// The function ends by calling itself, so this starts it again with other arguments.
    fn call_again(&mut self, id: usize, args: &'a [Arg], span: Span) -> Op {
        let params = &self.unit.program.functions[id].decl.params;
        let kinds = self.kinds_at(span);
        let this = self.this.clone();
        let (from, count) = self.call_values(params, this.as_ref().map(|(spot, ty)| (*spot, ty.as_ref())), args, Some(kinds));
        self.b.def_var(self.kinds, kinds);
        for (i, param) in params.iter().enumerate() {
            let (new, old) = (self.place(from + i), self.arg_spot(i));
            let local = self.locals.iter().find(|l| l.name == param.name.text).expect("a parameter is a variable").storage;
            match local {
                Storage::Register(variable, kind) => {
                    let value = self.unbox(new, kind, Some(span));
                    self.b.def_var(variable, value);
                }
                Storage::Spot(..) => {
                    self.drop_at(old);
                    self.shift(new, old);
                    // A new place for the value, because a closure may still have the old one.
                    self.share(&param.name.text, old);
                }
            }
        }
        for i in 0..count {
            self.mark(from + i, false);
        }
        self.forget(from);
        self.exit(Exit::Again);
        Op::Void
    }

    /// Calls a function of the library. `args` are what is written, and the function's parameters.
    fn call_library(&mut self, group: &str, name: &str, this: Option<Object>, args: Option<(&'a [Arg], &'static [Param])>, ty: Option<&Ty>, span: Span, to: Spot) -> Op {
        let from = self.depth;
        let mut count = 0;
        if let Some((args, params)) = args {
            // Without those that are left out and have no default.
            let place_of = |i: usize, arg: &Arg| match &arg.label {
                Some(label) => params.iter().position(|p| p.name.text == label.text),
                None => Some(i),
            };
            let given: Vec<Option<usize>> = args.iter().enumerate().map(|(i, arg)| place_of(i, arg)).collect();
            let there: Vec<usize> = (0..params.len()).filter(|i| given.contains(&Some(*i)) || params[*i].default.is_some()).collect();
            count = there.len();
            for _ in &there {
                self.push();
            }
            for (arg, index) in args.iter().zip(&given) {
                match index.and_then(|index| there.iter().position(|i| *i == index)) {
                    Some(place) => self.eval_into(&arg.value, from + place),
                    None => self.discard(&arg.value),
                }
            }
            for (place, index) in there.iter().enumerate().filter(|(_, index)| !given.contains(&Some(**index))) {
                // Defaults of the library are plain literals. Its places in the source mean nothing in the program.
                let spot = self.place(from + place);
                match params[*index].default.as_ref().map(|d| &d.kind) {
                    Some(ExprKind::Int(digits)) => {
                        let number = self.int(digits.parse().unwrap_or_default());
                        self.store(Op::In(Kind::Int, number), spot);
                    }
                    Some(ExprKind::Bool(b)) => {
                        let value = self.b.ins().iconst(types::I8, i64::from(*b));
                        self.store(Op::In(Kind::Bool, value), spot);
                    }
                    _ => self.set_tag(spot, tag::NONE),
                }
            }
        }
        self.high = self.high.max(from + 1);
        let function = self.unit.library_function(group, name, ty);
        let may_take = this.as_ref().is_some_and(|this| this.own.is_some());
        let at = self.address_or_none(this.as_ref().map(|this| this.at));
        let kinds = self.b.use_var(self.kinds);
        let arguments = [self.num(function), at, self.int(may_take.into()), self.address(self.place(from)), self.num(count), kinds, self.span(span), self.address(to)];
        self.attempt(Helper::library, &arguments);
        if let Some(place) = this.and_then(|this| this.own) {
            self.mark(place, false);
        }
        self.forget(from);
        Op::There
    }

    fn call_scope(&mut self, scope: Spot, name: &str, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let depth = self.depth;
        if name == "actor" {
            // One of them is a number, and the other one the function.
            let is_number = |arg: &Arg| arg.label.as_ref().is_some_and(|l| l.text == "waiting") || self.kind(&arg.value) == Some(Kind::Int);
            let (numbers, makes): (Vec<&Arg>, Vec<&Arg>) = args.iter().partition(|arg| is_number(arg));
            let from = self.evals(args.iter().map(|a| &a.value));
            let place = |wanted: &Arg| from + args.iter().position(|a| std::ptr::eq(a, wanted)).expect("it is one of them");
            let make = self.address(self.place(place(makes[0])));
            let (waiting, at) = match numbers.first() {
                Some(arg) => (self.address(self.place(place(arg))), arg.value.span),
                None => (self.int(0), span),
            };
            let arguments = [self.address(scope), make, waiting, self.span(at), self.span(span), self.address(to)];
            self.attempt(Helper::start_actor, &arguments);
            self.release(depth);
            return Op::There;
        }
        let function = self.eval_new(&args[0].value);
        let at = self.address(self.place(function));
        if name == "start" {
            let arguments = [self.address(scope), at, self.span(span), self.address(to)];
            self.attempt(Helper::start, &arguments);
        } else {
            let arguments = [self.address(scope), at, self.span(args[0].value.span), self.span(span), self.address(to)];
            self.attempt(Helper::spawn, &arguments);
        }
        self.release(depth);
        Op::There
    }

    /// `customers.add(...)` and `customers.remove(...)`
    fn call_table(&mut self, table: &'a Expr, adds: bool, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let depth = self.depth;
        let (store, ty, name) = match &table.kind {
            ExprKind::Name(name) => {
                let (this, ty) = self.this.clone().expect("the table belongs to the store around this");
                (this, ty, name)
            }
            ExprKind::Member { object, name, .. } => (self.object(object, &[&args[0].value]).at, self.ty(object).cloned(), &name.text),
            _ => unreachable!("the checker knows tables by their name"),
        };
        let shape = ty.as_ref().and_then(|ty| ty.present().id()).and_then(|id| self.unit.image.shapes.get(&id));
        let Some(Part::Table(number)) = shape.and_then(|s| s.parts.get(name)) else { unreachable!("the checker found the table") };
        let number = *number;
        let item = self.eval_new(&args[0].value);
        let arguments = [self.address(store), self.num(number), self.int(adds.into()), self.address(self.place(item)), self.span(span), self.address(to)];
        self.attempt(Helper::table, &arguments);
        self.mark(item, false);
        self.release(depth);
        Op::There
    }

    /// `parallel (a, b)`
    fn parallel(&mut self, works: &'a [Expr], span: Span, to: Spot) -> Op {
        let from = self.evals(works.iter());
        let spans = self.b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, works.len() as u32 * 8, 3));
        for (i, work) in works.iter().enumerate() {
            let at = self.span(work.span);
            self.b.ins().stack_store(types::I64, at, spans, i as i32 * 8);
        }
        let spans = self.b.ins().stack_addr(types::I64, spans, 0);
        let args = [self.address(self.place(from)), self.num(works.len()), spans, self.span(span), self.address(to)];
        self.attempt(Helper::parallel, &args);
        self.forget(from);
        Op::There
    }

    // ------------------------------------------------------------ Making values

    fn make_date(&mut self, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let mut parts = [None; 3];
        for (i, arg) in args.iter().enumerate() {
            let index = match &arg.label {
                Some(label) => ["year", "month", "day"].iter().position(|n| *n == label.text).unwrap_or(i),
                None => i,
            };
            parts[index] = Some(self.eval_kind(&arg.value, Kind::Int));
        }
        let [year, month, day] = parts.map(|part| part.unwrap_or_else(|| self.int(1)));
        let args = [year, month, day, self.span(span), self.address(to)];
        self.attempt(Helper::date, &args);
        Op::There
    }

    /// `Config(...)`, `UserId(5)` or `Customer(...)`
    fn make(&mut self, id: usize, args: &'a [Arg], span: Span, to: Spot) -> Op {
        let depth = self.depth;
        match &self.unit.program.types[id].kind {
            TypeKindInfo::Distinct(_) => {
                let value = self.eval_new(&args[0].value);
                let args = [self.num(id), self.address(self.place(value)), self.address(to)];
                self.help(Helper::distinct, &args);
            }
            TypeKindInfo::Data(fields) => {
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                let from = self.fields(args, &names, self.unit.headers.get(&id).copied());
                self.high = self.high.max(from + 1);
                let args = [self.num(id), self.address(self.place(from)), self.num(names.len()), self.address(to)];
                self.attempt(Helper::data, &args);
            }
            TypeKindInfo::Entity(_) => {
                let header = self.unit.headers.get(&id).copied().unwrap_or(&[]);
                let names: Vec<&str> = header.iter().map(|p| p.name.text.as_str()).collect();
                let from = self.fields(args, &names, Some(header));
                self.high = self.high.max(from + 1);
                let args = [self.num(id), self.address(self.place(from)), self.num(names.len()), self.span(span), self.address(to)];
                self.attempt(Helper::entity, &args);
            }
            TypeKindInfo::Collection if id == GRID => {
                let from = self.fields(args, &["rows", "columns", "item"], None);
                let args = [self.address(self.place(from)), self.span(span), self.address(to)];
                self.attempt(Helper::grid, &args);
                self.release(depth);
            }
            TypeKindInfo::Collection => {
                let from = match args {
                    [arg] => {
                        let place = self.eval_new(&arg.value);
                        self.address(self.place(place))
                    }
                    _ => self.int(0),
                };
                let args = [self.num(id), from, self.span(span), self.address(to)];
                self.attempt(Helper::converted, &args);
            }
            TypeKindInfo::Trait(_) | TypeKindInfo::Enum(_) => unreachable!("these are not made by their name"),
        }
        self.forget(depth);
        Op::There
    }

    /// What `Type name` starts with when no value is given.
    pub fn starting(&mut self, ty: &Ty, to: Spot) -> Op {
        let (empty, zero) = (self.depth, self.int(0));
        self.high = self.high.max(empty + 1);
        match ty {
            Ty::Int => return Op::In(Kind::Int, zero),
            Ty::Bool => return Op::In(Kind::Bool, self.b.ins().iconst(types::I8, 0)),
            Ty::Float => return Op::In(Kind::Float, self.b.ins().f64const(0.0)),
            Ty::Sized(_) if let Some(kind) = Kind::of(ty) => return Op::In(kind, zero),
            Ty::Sized(_) | Ty::Decimal => return self.any_number("0", false, ty, Span::default(), to),
            Ty::Str => return self.text(&[], to),
            Ty::Optional(_) | Ty::None => self.set_tag(to, tag::NONE),
            Ty::List(_) | Ty::Set(_) | Ty::Map(..) => {
                let helper = if let Ty::Map(..) = ty { Helper::map } else { Helper::list };
                let number = self.unit.ty(ty);
                let args = [self.address(self.place(empty)), zero, self.num(number), zero, self.address(to)];
                self.attempt(helper, &args);
            }
            Ty::Generic(id, _) | Ty::Named(id) if COLLECTIONS.iter().any(|(_, at, _)| at == id) => {
                let number = self.unit.ty(ty);
                let helper = if matches!(*id, HASH_MAP | MULTI_MAP) { Helper::map } else { Helper::list };
                debug_assert!(*id != GRID && *id != HASH_SET || helper == Helper::list);
                let args = [self.address(self.place(empty)), zero, self.num(number), zero, self.address(to)];
                self.attempt(helper, &args);
            }
            _ => unreachable!("the checker asks for a value of other types"),
        }
        Op::There
    }
}

/// The part of the library that a function belongs to.
fn group_of_function(function: &'static Function) -> &'static str {
    crate::check::group_of_function(function)
}

/// Whether a `?.` can end a chain early.
fn can_stop(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Member { object, optional, .. } => *optional || can_stop(object),
        ExprKind::Index { object, .. } => can_stop(object),
        ExprKind::Call { function, .. } => if let ExprKind::Member { .. } = function.kind { can_stop(function) } else { false },
        _ => false,
    }
}

/// Whether an expression cannot change a variable around it. Only statements do that.
pub(super) fn is_calm(expr: &Expr) -> bool {
    let all = |items: &[Expr]| items.iter().all(is_calm);
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::SelfValue | ExprKind::Name(_) | ExprKind::Variant(_) => true,
        // What it changes is shared, and never read where it is.
        ExprKind::Closure { .. } => true,
        ExprKind::Str(parts) => parts.iter().all(|p| if let StrPart::Expr(e) = p { is_calm(e) } else { true }),
        ExprKind::List(items) | ExprKind::Tuple(items) | ExprKind::Parallel(items) => all(items),
        ExprKind::Map(entries) => entries.iter().all(|(k, v)| is_calm(k) && is_calm(v)),
        ExprKind::Member { object, .. } => is_calm(object),
        ExprKind::Index { object, index } => is_calm(object) && is_calm(index),
        ExprKind::Call { function, args, .. } => is_calm(function) && args.iter().all(|a| is_calm(&a.value)),
        ExprKind::With { object, fields } => is_calm(object) && fields.iter().all(|(_, e)| is_calm(e)),
        ExprKind::Range { start, end, .. } => [start, end].into_iter().flatten().all(|e| is_calm(e)),
        ExprKind::Unary { value, .. } | ExprKind::Try(value) => is_calm(value),
        ExprKind::Binary { left, right, .. } => is_calm(left) && is_calm(right),
        ExprKind::Fallback { value, fallback } | ExprKind::Catch { value, fallback } => is_calm(value) && is_calm(fallback),
        _ => false,
    }
}
