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
}

const SHARED: &str = "uses a `Buffer` that other code can change";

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
        if let Private { shared: true, used: Some((span, node)) } = private {
            self.effects[node].outside.get_or_insert((span, SHARED.into()));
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
