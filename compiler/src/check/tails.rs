//! Finds the calls with which a function ends by calling itself. They need no extra stack, because nothing is left to do
//! after them.

use super::*;

pub(super) fn find(checker: &Checker) -> HashSet<Span> {
    let mut out = HashSet::new();
    for (id, info) in checker.functions.iter().enumerate() {
        // Each call of a `memo` function has a result to remember, and an action is a step of its own.
        if info.decl.memo.is_some() || info.action.is_some() || info.foreign.is_some() {
            continue;
        }
        let mut finder = Finder { checker, id, out: &mut out };
        match &info.decl.body {
            Some(Body_::Expr(value)) => finder.last(value),
            // The last statement of a function without a result ends it too.
            Some(Body_::Block(block)) if info.decl.result == ResultType::Void => finder.last_of(block),
            Some(Body_::Block(block)) => finder.block(block),
            None => {}
        }
    }
    out
}

struct Finder<'c, 'a> {
    checker: &'c Checker<'a>,
    id: usize,
    out: &'c mut HashSet<Span>,
}

impl Finder<'_, '_> {
    /// Looks at a value that is the function's result.
    fn last(&mut self, value: &Expr) {
        match &value.kind {
            ExprKind::Call { function, .. } if self.is_itself(function) => drop(self.out.insert(value.span)),
            // The caller gets the same error, whichever of the two calls passes it on.
            ExprKind::Try(value) => self.last(value),
            ExprKind::If { then, otherwise, .. } => {
                self.last_of(then);
                otherwise.iter().for_each(|e| self.last(e));
            }
            ExprKind::Match { arms, .. } => arms.iter().for_each(|arm| self.last(&arm.body)),
            ExprKind::Block(block) => self.last_of(block),
            _ => self.returns(value),
        }
    }

    /// Looks at a block whose last expression is the function's result.
    fn last_of(&mut self, block: &Block) {
        if ends_with_work(block) {
            return;
        }
        let Some((last, before)) = block.stmts.split_last() else { return };
        before.iter().for_each(|s| self.stmt(s));
        match &last.kind {
            StmtKind::Expr(value) => self.last(value),
            _ => self.stmt(last),
        }
    }

    /// Looks at a block for each `return`.
    fn block(&mut self, block: &Block) {
        if !ends_with_work(block) {
            block.stmts.iter().for_each(|s| self.stmt(s));
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Expr(value) => self.returns(value),
            StmtKind::For { body, .. } | StmtKind::While { body, .. } => self.block(body),
            _ => {}
        }
    }

    fn returns(&mut self, value: &Expr) {
        match &value.kind {
            ExprKind::Return(Some(value)) => self.last(value),
            ExprKind::If { then, otherwise, .. } => {
                self.block(then);
                otherwise.iter().for_each(|e| self.returns(e));
            }
            ExprKind::Match { arms, .. } => arms.iter().for_each(|arm| self.returns(&arm.body)),
            ExprKind::Block(block) => self.block(block),
            _ => {}
        }
    }

    fn is_itself(&self, function: &Expr) -> bool {
        if !matches!(function.kind, ExprKind::Name(_)) {
            return false;
        }
        if let Some(global) = self.checker.globals.get(&function.span) {
            return matches!(global, Global::Function(id) if *id == self.id);
        }
        let info = &self.checker.functions[self.id];
        match (self.checker.targets.get(&function.span), &info.owner, &function.kind) {
            (Some(Target::Attached(ty)), Some(owner), ExprKind::Name(name)) => ty == owner && *name == info.decl.name.text,
            _ => false,
        }
    }
}

/// Whether something runs when the block ends, so that a call in it is not the last thing.
fn ends_with_work(block: &Block) -> bool {
    block.stmts.iter().any(|s| matches!(s.kind, StmtKind::Defer(_) | StmtKind::Use { .. }))
}
