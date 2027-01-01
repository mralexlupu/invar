//! What a program does after an action: `after lend(book, member) { ... }`.
//!
//! It waits in a queue until the outermost action has succeeded. A few tasks that take turns with the rest of the program
//! then work through the queue, so that thousands of actions do not need thousands of stacks.

use super::*;

/// How many can be waiting for something at the same time.
const MOST_RUNNING: usize = 16;

/// An `after` that is to run.
pub(super) struct After<'a> {
    action: &'a str,
    names: &'a [Name],
    body: &'a Body,
    this: Option<Value<'a>>,
    args: Vec<Value<'a>>,
    span: Span,
    /// The action waits until it is done.
    waits: bool,
}

#[derive(Default)]
pub(super) struct Afters<'a> {
    /// For actions that are done, inside one that is not.
    pub planned: Vec<After<'a>>,
    queue: VecDeque<After<'a>>,
    running: usize,
    scope: Option<Arc<Scope<'a>>>,
    /// Why one of them stopped the program.
    crash: Option<Box<Diag>>,
}

impl<'a> Machine<'a, '_> {
    /// Notes the values of an action that is about to run, if it has an `after`.
    pub(super) fn plan_after(&self, id: usize, env: &Env<'a>, span: Span) -> Option<After<'a>> {
        let program = self.program;
        let (names, body) = *program.afters.get(&id)?;
        let Some(Value::Entity(this)) = &env.this else { return None };
        let waits = self.stores.iter().filter_map(Weak::upgrade).any(|s| key(&s) == this.owner.get() && s.waits.get());
        if self.is_test && !waits {
            return None;
        }
        let args = env.vars.iter().map(|(_, slot)| slot.borrow().clone()).collect();
        Some(After { action: &program.functions[id].decl.name.text, names, body, this: env.this.clone(), args, span, waits })
    }

    /// Runs or starts what the finished action has planned.
    pub(super) fn start_afters(&mut self) -> Eval<'a, ()> {
        if let Some(crash) = self.afters.crash.take() {
            return Err(Stop::Crash(crash));
        }
        for after in std::mem::take(&mut self.afters.planned) {
            if after.waits {
                self.run_after(after)?;
                continue;
            }
            let span = after.span;
            self.afters.queue.push_back(after);
            if self.afters.running == MOST_RUNNING {
                continue;
            }
            // It belongs to no scope of the program, so nothing cancels it.
            let scope = self.afters.scope.get_or_insert_with(|| Scope::new(self.hub.clone(), Token::new(None), true)).clone();
            self.afters.running += 1;
            self.start_with(&scope, Self::work_through_afters, span)?;
        }
        Ok(())
    }

    fn work_through_afters(&mut self) -> Eval<'a> {
        let mut result = Ok(Value::Void);
        while let Some(after) = self.afters.queue.pop_front() {
            if let Err(stop) = self.run_after(after) {
                if let Stop::Crash(diag) = &stop {
                    self.afters.crash = Some(diag.clone());
                }
                result = Err(stop);
                break;
            }
        }
        self.afters.running -= 1;
        result
    }

    /// Runs one, and shows its error if it fails. The action stays done.
    fn run_after(&mut self, after: After<'a>) -> Eval<'a, ()> {
        let mut env = Env { vars: Vec::with_capacity(after.args.len()), this: after.this, kinds: None };
        for (name, value) in after.names.iter().zip(after.args) {
            bind(&mut env, &name.text, value);
        }
        match self.body(after.body, &mut env) {
            Err(Stop::Fail(error) | Stop::Leave(error, _)) => {
                if self.has_open_window() {
                    self.report(&error);
                    return Ok(());
                }
                self.write(&format!("`after {}` failed with {}", after.action, self.show(&error)), after.span).map(|_| ())
            }
            result => result.map(|_| ()),
        }
    }

    /// Waits until all of them are done, before the program ends. If it ends because of a problem, they are cancelled.
    pub(super) fn finish_afters(&mut self, problem: Option<Diag>) -> Option<Diag> {
        let Some(scope) = self.afters.scope.take() else { return problem };
        if problem.is_some() {
            self.afters.queue.clear();
            scope.cancel();
        }
        let trouble = self.finish_scope(&scope);
        if problem.is_some() {
            return problem;
        }
        match (self.afters.crash.take(), trouble.as_deref()) {
            (Some(diag), _) => Some(*diag),
            (None, Some(crate::tasks::Outcome::Crashed(diag))) => Some((**diag).clone()),
            // One of them can start more.
            _ => self.finish_afters(None),
        }
    }
}
