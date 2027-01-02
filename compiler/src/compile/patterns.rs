//! Makes the code that compares values with patterns, and gives their parts names.

use super::body::{Exit, Gen, Kind, Op, Spot};
use super::*;
use crate::run::Helper;
use crate::value::{HELD_AT, VARIANT_AT, tag};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block as Label, InstBuilder, Value as Ssa, types};

/// Where to go if a value does not fit, and the first place to empty on the way.
type Misfit = (Label, usize);

impl<'a> Gen<'_, '_, 'a> {
    /// Goes through the cases of a `match`, and calls `each` with what runs in each.
    pub fn each_arm(&mut self, value: &'a Expr, arms: &'a [Arm], span: Span, each: &mut dyn FnMut(&mut Self, &'a Expr)) {
        let outer = self.depth;
        let guards: Vec<&Expr> = arms.iter().filter_map(|arm| arm.guard.as_ref()).collect();
        let value_at = self.object(value, &guards).at;
        let ty = self.ty(value).cloned();
        let end = self.b.create_block();
        for arm in arms {
            let (names, depth) = (self.locals.len(), self.depth);
            let misfit = (self.b.create_block(), depth);
            self.pattern(&arm.pattern, value_at, ty.as_ref(), misfit);
            if let Some(guard) = &arm.guard {
                let holds = self.condition(guard);
                self.need(holds, misfit);
            }
            each(self, &arm.body);
            self.locals.truncate(names);
            self.release(depth);
            self.b.ins().jump(end, &[]);
            self.b.switch_to_block(misfit.0);
        }
        let span = self.span(span);
        self.help(Helper::no_case, &[span]);
        self.exit(Exit::Stop);
        self.b.ins().jump(end, &[]);
        self.b.switch_to_block(end);
        self.release(outer);
    }

    /// Goes on if this is not 0.
    fn need(&mut self, holds: Ssa, (misfit, depth): Misfit) {
        let (fits, other) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(holds, fits, &[], other, &[]);
        self.b.switch_to_block(other);
        self.drop_live(depth);
        self.b.ins().jump(misfit, &[]);
        self.b.switch_to_block(fits);
    }

    /// Gives a name to a copy of a value.
    fn bind(&mut self, name: &'a str, at: Spot, ty: Option<&Ty>, span: Span) {
        let place = self.push();
        let op = match ty.and_then(Kind::of) {
            Some(kind) => Op::In(kind, self.unbox(at, kind, Some(span))),
            None => {
                self.copy(at, self.place(place));
                Op::There
            }
        };
        self.declare(name, op, place);
    }

    /// Goes on if the value at a place fits the pattern, and to `misfit` otherwise. `ty` is the value's type, if that is known.
    pub fn pattern(&mut self, pattern: &'a Pattern, at: Spot, ty: Option<&Ty>, misfit: Misfit) {
        let program = self.unit.program;
        match &pattern.kind {
            PatternKind::Any => {}
            PatternKind::Name(name) => self.bind(name, at, ty, pattern.span),
            PatternKind::Typed { ty: written, name } => {
                self.bind(&name.text, at, ty, pattern.span);
                let wanted = self.note(written.span).cloned().unwrap_or(Ty::Unknown);
                let wanted = self.unit.ty(&wanted);
                let args = [self.address(at), self.num(wanted)];
                let fits = self.help(Helper::is_typed, &args);
                self.need(fits, misfit);
            }
            PatternKind::Literal(literal) => {
                if let ExprKind::None = literal.kind {
                    let fits = self.has_tag(at, tag::NONE);
                    return self.need(fits, misfit);
                }
                let place = self.push();
                let spot = self.place(place);
                let op = self.eval(literal, spot);
                let fits = match op {
                    Op::In(kind @ (Kind::Int | Kind::Bool), wanted) => {
                        let (tag, register, held) = if kind == Kind::Int { (tag::INT, types::I64, HELD_AT) } else { (tag::BOOL, types::I8, crate::value::BOOL_AT) };
                        let is_kind = self.has_tag(at, tag);
                        let found = self.load(register, at, held);
                        let is_same = self.b.ins().icmp(IntCC::Equal, found, wanted);
                        self.b.ins().band(is_kind, is_same)
                    }
                    op => {
                        self.store(op, spot);
                        self.mark(place, true);
                        let args = [self.address(at), self.address(spot)];
                        self.help(Helper::same, &args)
                    }
                };
                self.release(place);
                self.need(fits, misfit);
            }
            PatternKind::Range { start, end, inclusive } => {
                let depth = self.depth;
                let (start, end) = (self.eval_new(start), self.eval_new(end));
                let args = [self.address(at), self.address(self.place(start)), self.address(self.place(end)), self.int((*inclusive).into())];
                let fits = self.help(Helper::between, &args);
                self.release(depth);
                self.need(fits, misfit);
            }
            PatternKind::Tuple(patterns) => {
                let types = if let Some(Ty::Tuple(types)) = ty.map(Ty::present) { types.iter().cloned().map(Some).collect() } else { vec![None; patterns.len()] };
                self.parts(patterns, at, &types, misfit);
            }
            PatternKind::Data { ty: written, fields } => {
                let wanted = self.note(written.span).cloned();
                let id = wanted.as_ref().and_then(Ty::id).expect("the checker notes the type");
                let (is_data, found) = (self.has_tag(at, tag::DATA), self.load(types::I64, at, HELD_AT));
                let is_it = self.b.ins().icmp_imm_u(IntCC::Equal, found, id as i64);
                let fits = self.b.ins().band(is_data, is_it);
                self.need(fits, misfit);
                let of = ty.map(Ty::present).filter(|ty| ty.id() == Some(id)).or(wanted.as_ref());
                let types = match &program.types[id].kind {
                    TypeKindInfo::Data(known) => known_types(&program.types[id].filled(known, of.map_or(&[], |ty| ty.args()))),
                    _ => Vec::new(),
                };
                self.parts(fields, at, &types, misfit);
            }
            PatternKind::Variant { name, fields, .. } => {
                let of = ty.map(Ty::present);
                let known = of.and_then(|ty| Some((ty.id()?, ty)));
                let mut field_types = Vec::new();
                match known.map(|(id, ty)| (&program.types[id], ty)) {
                    Some((info, ty)) if let TypeKindInfo::Enum(all) = &info.kind => {
                        let variant = all.iter().position(|(n, _)| *n == name.text).expect("the checker found it");
                        let (is_enum, found) = (self.has_tag(at, tag::ENUM), self.load(types::I64, at, VARIANT_AT));
                        let is_it = self.b.ins().icmp_imm_u(IntCC::Equal, found, variant as i64);
                        let fits = self.b.ins().band(is_enum, is_it);
                        self.need(fits, misfit);
                        field_types = known_types(&info.filled(&all[variant].1, ty.args()));
                    }
                    _ => {
                        let args = [self.address(at), self.name(&name.text)];
                        let fits = self.help(Helper::has_variant, &args);
                        self.need(fits, misfit);
                    }
                }
                self.parts(fields, at, &field_types, misfit);
            }
            PatternKind::List { before, rest, after } => {
                let value = self.address(at);
                let items = self.help(Helper::items_of, &[value]);
                self.need(items, misfit);
                let length = self.help(Helper::length, &[value]);
                let fixed = (before.len() + after.len()) as i64;
                let how = if rest.is_some() { IntCC::SignedGreaterThanOrEqual } else { IntCC::Equal };
                let fits = self.b.ins().icmp_imm_s(how, length, fixed);
                self.need(fits, misfit);
                if let Some(Rest { name: Some(name), .. }) = rest {
                    let place = self.push();
                    let args = [value, self.num(before.len()), self.num(after.len()), self.address(self.place(place))];
                    self.help(Helper::rest, &args);
                    self.declare(&name.text, Op::There, place);
                }
                let element = if let Some(Ty::List(ty)) = ty.map(Ty::present) { Some(&**ty) } else { None };
                let start = self.spot_at(items);
                for (i, pattern) in before.iter().enumerate() {
                    self.pattern(pattern, start.nth(i), element, misfit);
                }
                if !after.is_empty() {
                    let skipped = self.b.ins().iadd_imm_s(length, -(after.len() as i64));
                    let distance = self.b.ins().imul_imm_s(skipped, size_of::<crate::value::Value>() as i64);
                    let tail = self.b.ins().iadd(items, distance);
                    let tail = self.spot_at(tail);
                    for (i, pattern) in after.iter().enumerate() {
                        self.pattern(pattern, tail.nth(i), element, misfit);
                    }
                }
            }
        }
    }

    /// Compares the parts of a tuple, `data` or variant with patterns.
    fn parts(&mut self, patterns: &'a [Pattern], at: Spot, types: &[Option<Ty>], misfit: Misfit) {
        if patterns.iter().all(|p| matches!(p.kind, PatternKind::Any)) {
            return;
        }
        let args = [self.address(at), self.num(patterns.len())];
        let parts = self.help(Helper::parts_of, &args);
        self.need(parts, misfit);
        let first = self.spot_at(parts);
        for (i, pattern) in patterns.iter().enumerate() {
            self.pattern(pattern, first.nth(i), types.get(i).and_then(|ty| ty.as_ref()), misfit);
        }
    }
}

fn known_types(fields: &[crate::check::ParamInfo]) -> Vec<Option<Ty>> {
    fields.iter().map(|f| Some(f.ty.clone())).collect()
}
