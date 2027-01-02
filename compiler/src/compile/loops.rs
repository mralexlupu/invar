//! Makes the code of statements: declarations, assignments, loops, `defer` and `scope`.

use super::body::{Exit, Gen, Kind, Local, Op, Region, Spot, Storage};
use super::*;
use crate::run::{Helper, operator};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value as Ssa, types};

impl<'a> Gen<'_, '_, 'a> {
    // ------------------------------------------------------------ Blocks

    /// Runs a block. With `to`, its value is that of its last statement.
    pub fn block(&mut self, block: &'a Block, to: Option<Spot>) -> Op {
        self.all(&block.stmts.iter().collect::<Vec<_>>(), to)
    }

    pub fn discard_stmts(&mut self, stmts: Vec<&'a Stmt>) {
        self.all(&stmts, None);
    }

    fn all(&mut self, stmts: &[&'a Stmt], to: Option<Spot>) -> Op {
        let (names, depth) = (self.locals.len(), self.depth);
        let op = self.stmts(stmts, to);
        self.locals.truncate(names);
        self.release(depth);
        op
    }

    /// Runs statements. What they declare is still there afterwards.
    fn stmts(&mut self, stmts: &[&'a Stmt], to: Option<Spot>) -> Op {
        for (i, stmt) in stmts.iter().enumerate() {
            let rest = &stmts[i + 1..];
            match &stmt.kind {
                StmtKind::Defer(body) => return self.deferred(body, rest, to),
                StmtKind::Use { name, value, close } => {
                    let place = self.push();
                    let op = self.eval(value, self.place(place));
                    self.declare(&name.text, op, place);
                    return self.deferred(close, rest, to);
                }
                StmtKind::Expr(value) if rest.is_empty() => {
                    return match to {
                        Some(to) => self.eval(value, to),
                        None => {
                            self.discard(value);
                            Op::Void
                        }
                    };
                }
                _ => self.stmt(stmt),
            }
        }
        Op::Void
    }

    /// Runs the rest of a block, and then `body`, however the rest ends.
    fn deferred(&mut self, body: &'a Body, rest: &[&'a Stmt], to: Option<Spot>) -> Op {
        self.finally(
            |gen_| gen_.all(rest, to),
            |gen_, how| {
                let result = gen_.b.declare_var(types::I64);
                gen_.b.def_var(result, how);
                let stopped = gen_.b.ins().icmp_imm_u(IntCC::Equal, how, Exit::Stop as i64);
                let stopped = gen_.b.ins().uextend(types::I64, stopped);
                let why = gen_.help(Helper::put_away, &[stopped]);
                let (runs, next) = (gen_.b.create_block(), gen_.b.create_block());
                // After a crash, nothing runs any more.
                gen_.b.ins().brif(why, runs, &[], next, &[]);
                gen_.b.switch_to_block(runs);
                let one = gen_.int(1);
                let outer = gen_.help(Helper::clean, &[one]);
                gen_.finally(
                    |gen_| {
                        match body {
                            Body::Block(block) => gen_.discard_stmts(block.stmts.iter().collect()),
                            Body::Expr(value) => gen_.discard(value),
                        }
                        Op::Void
                    },
                    |gen_, ended| {
                        gen_.help(Helper::clean, &[outer]);
                        let is_normal = gen_.b.ins().icmp_imm_u(IntCC::Equal, ended, 0);
                        let is_normal = gen_.b.ins().uextend(types::I64, is_normal);
                        let again = gen_.b.ins().band(is_normal, stopped);
                        gen_.help(Helper::bring_back, &[why, again]);
                        ended
                    },
                );
                gen_.b.ins().jump(next, &[]);
                gen_.b.switch_to_block(next);
                gen_.b.use_var(result)
            },
        )
    }

    pub fn stmt(&mut self, stmt: &'a Stmt) {
        match &stmt.kind {
            StmtKind::Expr(value) => self.discard(value),
            StmtKind::Declare { ty, names, value, .. } => self.declaration(ty.as_ref(), names, value.as_ref()),
            StmtKind::Assign { place, op, value } => self.assignment(place, *op, value, stmt.span),
            StmtKind::For { variable: false, pattern, items, body } => match (&items.kind, &pattern.kind) {
                (ExprKind::Range { start: Some(start), end: Some(end), inclusive }, PatternKind::Name(_) | PatternKind::Any) => self.count(pattern, start, end, *inclusive, body),
                _ if matches!(self.ty(items), Some(Ty::Pipeline(..))) => self.for_pipeline(pattern, items, body),
                _ => self.for_each(pattern, items, &mut |gen_| gen_.discard_stmts(body.stmts.iter().collect())),
            },
            StmtKind::For { variable: true, pattern, items, body } => self.for_var(pattern, items, body),
            StmtKind::ParallelFor { items, at_once, work } => {
                let depth = self.depth;
                let from = self.eval_new(items);
                let (count, count_span) = match at_once {
                    Some(count) => {
                        let place = self.eval_new(count);
                        (self.address(self.place(place)), count.span)
                    }
                    None => (self.int(0), items.span),
                };
                let work = self.eval_new(work);
                let args = [self.address(self.place(from)), count, self.address(self.place(work)), self.span(items.span), self.span(count_span)];
                self.attempt(Helper::parallel_for, &args);
                self.forget(depth);
            }
            StmtKind::While { name, condition, body } => self.while_loop(name.as_ref(), condition, body),
            StmtKind::Defer(_) | StmtKind::Use { .. } => unreachable!("`stmts` does these"),
            StmtKind::Assert { value, fails: None } => self.assert(value),
            StmtKind::Assert { value, fails: Some(wanted) } => {
                let failed = self.b.declare_var(types::I64);
                let no = self.int(0);
                self.b.def_var(failed, no);
                self.catch(
                    |gen_| {
                        gen_.discard(value);
                        Op::Void
                    },
                    |gen_| {
                        let yes = gen_.int(1);
                        gen_.b.def_var(failed, yes);
                    },
                );
                let ty = self.note(wanted.span).cloned().unwrap_or(Ty::Unknown);
                let (ty, failed) = (self.unit.ty(&ty), self.b.use_var(failed));
                let args = [self.num(ty), failed, self.span(value.span)];
                self.attempt(Helper::expect_failure, &args);
            }
            StmtKind::Scope { name, body } => {
                let (names, place) = (self.locals.len(), self.push());
                let at = self.address(self.place(place));
                let open = self.help(Helper::begin_scope, &[at]);
                self.mark(place, true);
                self.locals.push(Local { name: &name.text, storage: Storage::Spot(self.place(place), false), is_scope: true, is_bound: false });
                self.finally(
                    |gen_| gen_.block(body, None),
                    |gen_, how| {
                        let span = gen_.span(name.span);
                        gen_.help(Helper::end_scope, &[open, how, span])
                    },
                );
                self.locals.truncate(names);
                self.release(place);
            }
            StmtKind::Widget { .. } => unreachable!("widgets are only in views"),
        }
    }

    fn declaration(&mut self, ty: Option<&'a Type>, names: &'a [Name], value: Option<&'a Expr>) {
        let ty = ty.and_then(|ty| self.note(ty.span));
        if let [name] = names {
            let place = self.push();
            let spot = self.place(place);
            let op = match value {
                Some(value) => self.eval(value, spot),
                None => self.starting(ty.expect("the type is written"), spot),
            };
            let op = match ty.map(Kind::of) {
                // The variable can hold something else later, such as `none`.
                Some(None) => {
                    self.store(op, spot);
                    Op::There
                }
                Some(Some(kind)) if matches!(op, Op::There) => Op::In(kind, self.unbox(spot, kind, value.map(|v| v.span))),
                _ => op,
            };
            return self.declare(&name.text, op, place);
        }
        let first = self.depth;
        for _ in names {
            self.push();
        }
        let tuple = self.eval_new(value.expect("the checker asks for a value"));
        let (at, count) = (self.address(self.place(tuple)), self.num(names.len()));
        let parts = self.help(Helper::parts_of, &[at, count]);
        for i in 0..names.len() {
            self.copy(self.spot_at(parts).nth(i), self.place(first + i));
        }
        self.release(tuple);
        for (i, name) in names.iter().enumerate() {
            self.declare(&name.text, Op::There, first + i);
        }
    }

    // ------------------------------------------------------------ Assignment

    fn assignment(&mut self, place: &'a Expr, op: AssignOp, value: &'a Expr, span: Span) {
        if matches!(&place.kind, ExprKind::Name(name) if name == "_") {
            return self.discard(value);
        }
        if op == AssignOp::Set && self.changes_itself(place, value) {
            return;
        }
        let op = match op {
            AssignOp::Set => None,
            AssignOp::Add => Some(BinaryOp::Add),
            AssignOp::Sub => Some(BinaryOp::Sub),
            AssignOp::Mul => Some(BinaryOp::Mul),
            AssignOp::Div => Some(BinaryOp::Div),
        };
        let depth = self.depth;
        let number = self.int(operator(op));
        // The place comes first, and then the value, so that `total += f()` sees what `f` did to `total`.
        if let Some(storage) = self.variable(place) {
            match storage {
                Storage::Register(variable, kind) => {
                    let new = self.eval_kind(value, kind);
                    let new = match op {
                        None => new,
                        Some(op) => {
                            let old = self.b.use_var(variable);
                            let scratch = self.push();
                            let Op::In(_, sum) = self.calculated(op, kind, old, new, span, self.place(scratch)) else { unreachable!("numbers give a number") };
                            sum
                        }
                    };
                    self.b.def_var(variable, new);
                }
                Storage::Spot(spot, is_cell) => {
                    let new = self.eval_new(value);
                    let from = self.address(self.place(new));
                    let to = self.address(spot);
                    match (op, is_cell) {
                        (None, false) => {
                            self.drop_at(spot);
                            self.shift(self.place(new), spot);
                        }
                        (None, true) => {
                            self.help(Helper::cell_set, &[to, from]);
                        }
                        (Some(_), _) => {
                            let args = [to, number, from, self.span(span)];
                            self.attempt(Helper::assign_variable, &args);
                        }
                    }
                }
            }
            return self.forget(depth);
        }
        if let Some((object, field)) = self.field_place(place, &[value]) {
            let new = self.eval_new(value);
            let args = [self.address(object), self.num(field), number, self.address(self.place(new)), self.span(span)];
            self.attempt(Helper::assign_field, &args);
            self.mark(new, false);
            return self.release(depth);
        }
        if let ExprKind::Index { object, index } = &place.kind {
            let found = match self.variable(object) {
                Some(Storage::Spot(spot, _)) => Some((spot, 0)),
                _ => self.field_place(object, &[index, value]).map(|(object, field)| (object, field + 1)),
            };
            if let Some((object, field)) = found {
                let at = self.eval_new(index);
                let new = self.eval_new(value);
                let args = [self.address(object), self.num(field), self.address(self.place(at)), self.span(index.span), number, self.address(self.place(new)), self.span(span)];
                self.attempt(Helper::assign_index, &args);
                self.mark(at, false);
                self.mark(new, false);
                return self.release(depth);
            }
        }
        let to = self.place_of(place);
        let new = self.eval_new(value);
        let args = [self.address(self.place(to)), number, self.address(self.place(new)), self.span(span)];
        self.attempt(Helper::assign, &args);
        self.mark(new, false);
        self.release(depth);
    }

    fn calculated(&mut self, op: BinaryOp, kind: Kind, a: Ssa, b: Ssa, span: Span, to: Spot) -> Op {
        match kind {
            Kind::Float => Op::In(
                kind,
                match op {
                    BinaryOp::Add => self.b.ins().fadd(a, b),
                    BinaryOp::Sub => self.b.ins().fsub(a, b),
                    BinaryOp::Mul => self.b.ins().fmul(a, b),
                    _ => self.b.ins().fdiv(a, b),
                },
            ),
            _ => self.whole_numbers(op, kind, a, b, span, to),
        }
    }

    /// The variable that an expression is, if it is one that code can change directly.
    fn variable(&self, expr: &Expr) -> Option<Storage> {
        let ExprKind::Name(name) = &expr.kind else { return None };
        self.local(name).filter(|l| !l.is_bound).map(|l| l.storage)
    }

    /// The entity and the field that an expression names, if it is the field of an entity.
    fn field_place(&mut self, expr: &'a Expr, before: &[&'a Expr]) -> Option<(Spot, usize)> {
        let is_entity = |gen_: &Self, ty: &Ty| ty.present().id().is_some_and(|id| matches!(gen_.unit.program.types[id].kind, TypeKindInfo::Entity(_)));
        match &expr.kind {
            ExprKind::Name(name) if self.local(name).is_none() => {
                let (this, ty) = self.this.clone()?;
                let ty = ty.filter(|ty| is_entity(self, ty))?;
                Some((this, self.field_of(&ty, name)?))
            }
            ExprKind::Member { object, name, .. } => {
                let ty = self.ty(object).filter(|ty| is_entity(self, ty))?;
                let field = self.field_of(ty, &name.text)?;
                Some((self.object(object, before).at, field))
            }
            _ => None,
        }
    }

    /// Whether a name is a value, and not a type or module.
    fn is_value(&self, expr: &Expr) -> bool {
        let ExprKind::Name(name) = &expr.kind else { return true };
        self.local(name).is_some() || self.this.as_ref().and_then(|(_, ty)| ty.as_ref()).is_some_and(|ty| self.field_of(ty, name).is_some())
    }

    /// Notes the place that an expression stands for, as a value in a new place on top.
    pub fn place_of(&mut self, expr: &'a Expr) -> usize {
        let to = self.push();
        let to_at = self.address(self.place(to));
        self.mark(to, true);
        match &expr.kind {
            ExprKind::Name(name) => {
                if let Some(local) = self.local(name).cloned() {
                    if local.is_bound {
                        let args = [self.name(name), self.span(expr.span), to_at];
                        self.attempt(Helper::place_of_bound, &args);
                        return to;
                    }
                    if let Storage::Spot(spot, is_cell) = local.storage {
                        let at = self.address(spot);
                        self.help(if is_cell { Helper::place_of_cell } else { Helper::place_of_local }, &[at, to_at]);
                        return to;
                    }
                }
            }
            ExprKind::Index { object, index } => {
                self.forget(to);
                let to = self.place_of(object);
                let at = self.eval_new(index);
                let args = [self.address(self.place(to)), self.address(self.place(at)), self.span(index.span)];
                self.help(Helper::place_index, &args);
                self.forget(at);
                return to;
            }
            _ => {}
        }
        if let Some((object, field)) = self.field_place(expr, &[]) {
            let args = [self.address(object), self.num(field), self.span(expr.span), to_at];
            self.attempt(Helper::place_of_field, &args);
            self.release(to + 1);
            return to;
        }
        if let ExprKind::Member { object, name, .. } = &expr.kind
            && match self.ty(object) {
                Some(ty) => self.field_of(ty, &name.text).is_some(),
                // The runtime finds out.
                None => self.is_value(object),
            }
        {
            self.forget(to);
            let to = self.place_of(object);
            let args = [self.address(self.place(to)), self.name(&name.text), self.span(name.span)];
            self.attempt(Helper::place_member, &args);
            return to;
        }
        let value = self.eval_new(expr);
        let at = self.address(self.place(value));
        self.help(Helper::place_of_value, &[at, to_at]);
        self.forget(value);
        to
    }

    /// `m = m.remove(key)`, `queue = queue.add(item)` and the like change the collection in place. Gives whether this is such
    /// an assignment. What is added must not change the variable, because it is worked out before the collection is read.
    fn changes_itself(&mut self, place: &'a Expr, value: &'a Expr) -> bool {
        let (ExprKind::Name(own), ExprKind::Call { function, args, .. }) = (&place.kind, &value.kind) else { return false };
        let ExprKind::Member { object, name, optional: false } = &function.kind else { return false };
        if !matches!(name.text.as_str(), "remove" | "add" | "set" | "add_first" | "add_last" | "without_first" | "without_last")
            || !matches!(&object.kind, ExprKind::Name(n) if n == own)
            || self.unit.program.targets.contains_key(&name.span)
            || !args.iter().all(|arg| arg.label.is_none() && self.only_makes(&arg.value))
            || !matches!(self.ty(object), Some(ty) if matches!(ty, Ty::Map(..) | Ty::Set(_)) || ty.id().is_some_and(|id| crate::check::collection_name(id).is_some()))
        {
            return false;
        }
        let depth = self.depth;
        let to = self.place_of(place);
        let from = self.evals(args.iter().map(|a| &a.value));
        let args = [self.address(self.place(to)), self.name(&name.text), self.address(self.place(from)), self.num(args.len()), self.span(value.span)];
        self.attempt(Helper::change_in_place, &args);
        self.forget(from);
        self.release(depth);
        true
    }

    /// Whether an expression changes nothing: it only reads, or makes a list or a value of a type from such expressions.
    fn only_makes(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::List(items) | ExprKind::Tuple(items) => items.iter().all(|e| self.only_makes(e)),
            ExprKind::Call { function, args, .. } => {
                matches!(self.unit.program.globals.get(&function.span), Some(crate::check::Global::Type(id)) if matches!(self.unit.program.types[*id].kind, crate::check::TypeKindInfo::Data(_) | crate::check::TypeKindInfo::Distinct(_)))
                    && args.iter().all(|a| self.only_makes(&a.value))
            }
            _ => only_reads(expr),
        }
    }

    // ------------------------------------------------------------ Loops

    /// Runs the body of a loop, whose own places start at `depth`. Afterwards the code is where the loop goes on with its
    /// next step. Gives where it ends.
    fn step(&mut self, depth: usize, end: cranelift_codegen::ir::Block, body: impl FnOnce(&mut Self)) {
        let next = self.b.create_block();
        let names = self.locals.len();
        self.regions.push(Region::Loop { on_break: end, on_continue: next, depth });
        body(self);
        self.regions.pop();
        self.locals.truncate(names);
        self.release(depth);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(next);
    }

    /// `for i in a..<b`
    fn count(&mut self, pattern: &'a Pattern, start: &'a Expr, end: &'a Expr, inclusive: bool, body: &'a Block) {
        let (start, end) = (self.eval_kind(start, Kind::Int), self.eval_kind(end, Kind::Int));
        let at = self.b.declare_var(types::I64);
        self.b.def_var(at, start);
        let (head, done) = (self.b.create_block(), self.b.create_block());
        let how = if inclusive { IntCC::SignedLessThanOrEqual } else { IntCC::SignedLessThan };
        let has_any = self.b.ins().icmp(how, start, end);
        // The last number is found before, because the one after it may not exist.
        let last = if inclusive { end } else { self.b.ins().iadd_imm_s(end, -1) };
        self.b.ins().brif(has_any, head, &[], done, &[]);
        self.b.switch_to_block(head);
        self.go_on();
        let depth = self.depth;
        self.step(depth, done, |gen_| {
            if let PatternKind::Name(name) = &pattern.kind {
                let (place, value) = (gen_.push(), gen_.b.use_var(at));
                gen_.declare(name, Op::In(Kind::Int, value), place);
            }
            gen_.discard_stmts(body.stmts.iter().collect());
        });
        let now = self.b.use_var(at);
        let is_last = self.b.ins().icmp(IntCC::Equal, now, last);
        let more = self.b.create_block();
        self.b.ins().brif(is_last, done, &[], more, &[]);
        self.b.switch_to_block(more);
        let next = self.b.ins().iadd_imm_s(now, 1);
        self.b.def_var(at, next);
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(done);
    }

    /// Gets the next element of a loop into a new place, and goes to `end` if there is none. `found` is what a helper such
    /// as `next_of` gave.
    fn element(&mut self, found: Ssa, end: cranelift_codegen::ir::Block) {
        let (other, there) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(found, other, &[], there, &[]);
        self.b.switch_to_block(other);
        let stopped = self.b.ins().icmp_imm_u(IntCC::Equal, found, 2);
        self.stop_if(stopped);
        self.b.ins().jump(end, &[]);
        self.b.switch_to_block(there);
    }

    /// `for x in items`
    pub fn for_each(&mut self, pattern: &'a Pattern, items: &'a Expr, body: &mut dyn FnMut(&mut Self)) {
        let from = self.eval_new(items);
        let at = self.address(self.place(from));
        self.help(Helper::looped, &[at]);
        self.mark(from, true);
        let element = match self.ty(items) {
            Some(Ty::List(ty) | Ty::Set(ty) | Ty::Buffer(ty) | Ty::Receiver(ty)) => Some((**ty).clone()),
            Some(Ty::Range) => Some(Ty::Int),
            _ => None,
        };
        let index = self.b.declare_var(types::I64);
        let zero = self.int(0);
        self.b.def_var(index, zero);
        let (head, done) = (self.b.create_block(), self.b.create_block());
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let now = self.b.use_var(index);
        let item = self.push();
        let args = [self.address(self.place(from)), now, self.span(items.span), self.address(self.place(item))];
        let found = self.help(Helper::next_of, &args);
        self.element(found, done);
        self.mark(item, true);
        let next = self.b.ins().iadd_imm_s(now, 1);
        self.b.def_var(index, next);
        self.step(item, done, |gen_| {
            gen_.bind_element(pattern, item, element);
            body(gen_);
        });
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(done);
        self.release(from);
    }

    /// Gives the names of a pattern to an element, which always fits.
    fn bind_element(&mut self, pattern: &'a Pattern, item: usize, ty: Option<Ty>) {
        if let PatternKind::Name(name) = &pattern.kind {
            let op = match ty.as_ref().and_then(Kind::of) {
                Some(kind) => Op::In(kind, self.unbox(self.place(item), kind, Some(pattern.span))),
                None => Op::There,
            };
            return self.declare(name, op, item);
        }
        let next = self.b.create_block();
        let spot = self.place(item);
        // Names of a part that does not fit would be missing, but the checker allows only patterns that always fit.
        self.pattern(pattern, spot, ty.as_ref(), (next, self.depth));
        let fits = self.b.create_block();
        self.b.ins().jump(fits, &[]);
        self.b.switch_to_block(next);
        let span = self.span(pattern.span);
        self.help(Helper::no_case, &[span]);
        self.exit(Exit::Stop);
        self.b.ins().jump(fits, &[]);
        self.b.switch_to_block(fits);
    }

    /// `for var x in items`, which puts each element back after its step if it changed.
    fn for_var(&mut self, pattern: &'a Pattern, items: &'a Expr, body: &'a Block) {
        let place = self.place_of(items);
        let from = self.push();
        let args = [self.address(self.place(place)), self.address(self.place(from))];
        self.attempt(Helper::place_read, &args);
        self.help(Helper::looped, &args[1..]);
        self.mark(from, true);
        self.unit.image.patterns.push(shape_of(pattern));
        let shape = self.unit.image.patterns.len() - 1;
        let element = if let Some(Ty::List(ty)) = self.ty(items) { Some((**ty).clone()) } else { None };
        let index = self.b.declare_var(types::I64);
        let zero = self.int(0);
        self.b.def_var(index, zero);
        let (head, done) = (self.b.create_block(), self.b.create_block());
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let now = self.b.use_var(index);
        let item = self.push();
        let args = [self.address(self.place(from)), now, self.span(items.span), self.address(self.place(item))];
        let found = self.help(Helper::next_of, &args);
        self.element(found, done);
        self.mark(item, true);
        let next = self.b.ins().iadd_imm_s(now, 1);
        self.b.def_var(index, next);
        self.step(item, done, |gen_| {
            let first = gen_.locals.len();
            let spot = gen_.place(item);
            // The element itself is still needed, so its names get copies.
            let (misfit, fits) = (gen_.b.create_block(), gen_.b.create_block());
            gen_.pattern(pattern, spot, element.as_ref(), (misfit, gen_.depth));
            gen_.b.ins().jump(fits, &[]);
            gen_.b.switch_to_block(misfit);
            let span = gen_.span(pattern.span);
            gen_.help(Helper::no_case, &[span]);
            gen_.exit(Exit::Stop);
            gen_.b.ins().jump(fits, &[]);
            gen_.b.switch_to_block(fits);
            let names: Vec<Local> = gen_.locals[first..].to_vec();
            gen_.finally(
                |gen_| gen_.block(body, None),
                |gen_, how| {
                    let values = gen_.depth;
                    for name in &names {
                        let to = gen_.push();
                        let to = gen_.place(to);
                        let op = gen_.read_local(name.storage, None, to, pattern.span);
                        gen_.store(op, to);
                    }
                    gen_.high = gen_.high.max(values + 1);
                    let stopped = gen_.b.ins().icmp_imm_u(IntCC::Equal, how, Exit::Stop as i64);
                    let stopped = gen_.b.ins().uextend(types::I64, stopped);
                    let args = [
                        gen_.address(gen_.place(place)),
                        now,
                        gen_.address(gen_.place(item)),
                        gen_.num(shape),
                        gen_.address(gen_.place(values)),
                        gen_.num(names.len()),
                        gen_.span(items.span),
                        stopped,
                    ];
                    let stops = gen_.help(Helper::write_back, &args);
                    // It leaves the names alone after a crash.
                    for i in values..gen_.depth {
                        gen_.mark(i, true);
                    }
                    gen_.release(values);
                    let one = gen_.int(Exit::Stop as i64);
                    gen_.b.ins().select(stops, one, how)
                },
            );
        });
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(done);
        self.release(place);
    }

    /// `for x in pipeline`, whose stages work while the loop runs.
    fn for_pipeline(&mut self, pattern: &'a Pattern, items: &'a Expr, body: &'a Block) {
        let from = self.eval_new(items);
        let args = [self.address(self.place(from)), self.span(items.span)];
        let running = self.help(Helper::begin_pipeline, &args);
        let failed = self.b.ins().icmp_imm_u(IntCC::Equal, running, 0);
        self.stop_if(failed);
        let element = if let Some(Ty::Pipeline(ty, _)) = self.ty(items) { Some((**ty).clone()) } else { None };
        let after = self.b.create_block();
        // `break` has to end the pipeline too, so it goes through that.
        self.regions.push(Region::Loop { on_break: after, on_continue: after, depth: self.depth });
        self.finally(
            |gen_| {
                let (head, done) = (gen_.b.create_block(), gen_.b.create_block());
                gen_.b.ins().jump(head, &[]);
                gen_.b.switch_to_block(head);
                let item = gen_.push();
                let args = [running, gen_.address(gen_.place(item))];
                let found = gen_.help(Helper::next_result, &args);
                gen_.element(found, done);
                gen_.mark(item, true);
                let (next, names) = (gen_.b.create_block(), gen_.locals.len());
                let stop = gen_.b.create_block();
                gen_.regions.push(Region::Loop { on_break: stop, on_continue: next, depth: item });
                gen_.bind_element(pattern, item, element);
                gen_.discard_stmts(body.stmts.iter().collect());
                gen_.regions.pop();
                gen_.locals.truncate(names);
                gen_.release(item);
                gen_.b.ins().jump(next, &[]);
                gen_.b.switch_to_block(next);
                gen_.b.ins().jump(head, &[]);
                gen_.b.switch_to_block(stop);
                gen_.exit(Exit::Break);
                gen_.b.ins().jump(done, &[]);
                gen_.b.switch_to_block(done);
                Op::Void
            },
            |gen_, how| {
                let span = gen_.span(items.span);
                gen_.help(Helper::end_pipeline, &[running, how, span])
            },
        );
        self.regions.pop();
        self.b.ins().jump(after, &[]);
        self.b.switch_to_block(after);
        self.release(from);
    }

    fn while_loop(&mut self, name: Option<&'a Name>, condition: &'a Expr, body: &'a Block) {
        let (head, runs, done) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let depth = self.depth;
        let names = self.locals.len();
        self.holds(name, condition, runs, done);
        self.go_on();
        self.step(depth, done, |gen_| gen_.discard_stmts(body.stmts.iter().collect()));
        self.locals.truncate(names);
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(done);
    }
}

/// Whether an expression runs no other code, so that it does not matter when that happens.
fn only_reads(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::Name(_) | ExprKind::SelfValue => true,
        ExprKind::Str(parts) => parts.iter().all(|p| if let StrPart::Expr(e) = p { only_reads(e) } else { true }),
        ExprKind::Member { object, .. } => only_reads(object),
        ExprKind::Tuple(items) => items.iter().all(only_reads),
        ExprKind::Unary { value, .. } => only_reads(value),
        ExprKind::Binary { left, right, .. } => only_reads(left) && only_reads(right),
        _ => false,
    }
}

/// Which parts of a pattern have names.
fn shape_of(pattern: &Pattern) -> image::Pattern {
    match &pattern.kind {
        PatternKind::Name(_) | PatternKind::Typed { .. } => image::Pattern::Name,
        PatternKind::Tuple(all) | PatternKind::Data { fields: all, .. } | PatternKind::Variant { fields: all, .. } => image::Pattern::Parts(all.iter().map(shape_of).collect()),
        // The checker allows no names in a list that is changed in place.
        PatternKind::Any | PatternKind::Literal(_) | PatternKind::Range { .. } | PatternKind::List { .. } => image::Pattern::Fixed,
    }
}

