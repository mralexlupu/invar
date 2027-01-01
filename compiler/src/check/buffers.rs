//! Buffers. They change in place, so what they hold cannot be undone or tracked like the fields of entities.
//!
//! A buffer that never leaves the function that made it is nobody else's concern, so using it has no effect outside. For
//! any other, reading and changing it both count as effects.

use super::*;

/// A local that starts with a new buffer.
#[derive(Clone, Copy, Default)]
pub(super) struct Private {
    /// Other names may stand for the same buffer.
    pub shared: bool,
    /// Where it is first used, and by which function.
    pub used: Option<(Span, usize)>,
    /// It is an `Iterate`, which is used up by going over it.
    pub is_sequence: bool,
}

/// What is known about a type that `for` can go over because it has `next`.
pub(super) struct Iterated {
    pub element: Ty,
    pub fails: Vec<Ty>,
    /// The type's own `next`.
    next: Option<usize>,
}

const SHARED: &str = "uses a `Buffer` that other code can change";
const USED_UP: &str = "goes over an `Iterate` that other code can use too";

impl Checker<'_> {
    /// `Buffer()` or `Buffer(list)`
    pub(super) fn make_buffer(&mut self, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let item = Ty::Param("T".into());
        let mut known = Known::new();
        if let Some(Ty::Buffer(item)) = expected.map(Ty::present)
            && types.is_empty()
        {
            known.insert("T".into(), (**item).clone());
        }
        let signature = Signature {
            name: "Buffer".into(),
            generics: vec![("T".into(), Vec::new())],
            params: vec![ParamInfo { name: "items".into(), ty: Ty::List(Box::new(item.clone())), has_default: true }],
            result: Ty::Buffer(Box::new(item)),
            fails: Vec::new(),
            passes_errors: false,
        };
        self.call(signature, known, types, args, span, None)
    }

    fn private(&mut self, expr: &Expr) -> Option<&mut Private> {
        let ExprKind::Name(name) = &expr.kind else { return None };
        let index = self.local(name)?;
        self.body.locals[index].buffer.as_mut()
    }

    /// Checks something that is only used through its members and elements, so that nobody else gets hold of it.
    pub(super) fn keep_private<T>(&mut self, object: &Expr, check: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.private(object).map(|p| p.shared);
        let result = check(self);
        if let (Some(before), Some(private)) = (before, self.private(object)) {
            private.shared = before;
        }
        result
    }

    /// Notes that an expression passes a buffer on.
    pub(super) fn share_buffer(&mut self, index: usize) {
        if let Some(private) = &mut self.body.locals[index].buffer {
            private.shared = true;
        }
    }

    /// Notes that this reads or changes what a buffer holds.
    pub(super) fn uses_buffer(&mut self, object: &Expr, span: Span) {
        let node = self.body.node;
        match self.private(object) {
            Some(private) => {
                private.used.get_or_insert((span, node));
            }
            None => self.impure(span, SHARED.into()),
        }
    }

    /// Once all uses of a local are known.
    pub(super) fn close_buffer(&mut self, private: Private) {
        if let Private { shared: true, used: Some((span, node)), is_sequence } = private {
            let why = if is_sequence { USED_UP } else { SHARED };
            self.effects[node].outside.get_or_insert((span, why.into()));
        }
    }

    /// The type's own `next` among these members.
    pub(super) fn next_of(&self, attached: &Attached) -> Option<usize> {
        attached.functions.iter().copied().find(|f| self.functions[*f].decl.name.text == "next")
    }

    pub(super) fn iterated(&self, ty: &Ty) -> Option<Iterated> {
        if ty.id() == Some(ITERATE) || matches!(ty, Ty::Param(_)) {
            let element = self.trait_of(ty, ITERATE)?.remove(0);
            return Some(Iterated { element, fails: Vec::new(), next: None });
        }
        self.attached.iter().find_map(|a| {
            let (found, _) = a.traits.iter().find(|(t, _)| t.id() == Some(ITERATE))?;
            let (known, next) = (self.belongs(a, ty)?, self.next_of(a)?);
            let fails = self.functions[next].signature.as_ref().map_or(Vec::new(), |s| fill_errors(&s.fails, &known));
            Some(Iterated { element: found.args()[0].fill(&known), fails, next: Some(next) })
        })
    }

    /// Whether an expression makes an `Iterate` that nothing else knows, or names one that only this function has.
    pub(super) fn is_fresh(&mut self, expr: &Expr) -> bool {
        let ExprKind::Call { function, args, .. } = &expr.kind else { return self.private(expr).is_some() };
        // Checking an argument again, without what is expected of it, could read it wrongly. Only `zip` takes an `Iterate`.
        let is_zip = matches!(&function.kind, ExprKind::Member { name, .. } if name.text == "zip");
        let others = !is_zip || args.iter().all(|a| self.is_fresh(&a.value));
        others
            && match &function.kind {
                ExprKind::Name(name) => ["iterate", "unfold"].contains(&name.as_str()) && !self.names.functions.contains_key(name),
                ExprKind::Member { object, .. } => match self.peek(object) {
                    ty if ty.id() == Some(ITERATE) => self.is_fresh(object),
                    ty => matches!(ty, Ty::List(_) | Ty::Range) || collected(&ty).is_some() || map_parts(&ty).is_some(),
                },
                _ => false,
            }
    }

    /// Notes that this takes elements out of something with `next`.
    pub(super) fn goes_over(&mut self, object: &Expr, ty: &Ty, span: Span) {
        if let Some(Iterated { next: Some(next), .. }) = self.iterated(ty) {
            return self.calls(next, span);
        }
        let node = self.body.node;
        if let Some(private) = self.private(object) {
            private.used.get_or_insert((span, node));
        } else if !self.is_fresh(object) {
            self.impure(span, USED_UP.into());
        }
    }

    /// The type of something that will be checked again.
    pub(super) fn peek(&mut self, object: &Expr) -> Ty {
        let used: Vec<bool> = self.body.locals.iter().map(|l| l.used).collect();
        let ty = self.keep_private(object, |c| c.silent(object));
        self.body.locals.iter_mut().zip(used).for_each(|(local, used)| local.used = used);
        ty
    }
}
