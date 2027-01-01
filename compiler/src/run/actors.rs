//! Runs actors, which own an entity in a domain of their own, and `race`.
//!
//! An actor is a parallel task that takes calls from a channel, one after the other. A call is a pair: the function, and
//! the sender for its result or `none`. The task ends once nobody can send any more.

use super::parallel::Guard;
use super::turns::Wait;
use super::*;
use crate::tasks::{Halt, Outcome, Parcel, ReceiverEnd, SenderEnd, Task, channel};

/// How many calls can wait for an actor, if the program does not say.
const WAITING: i64 = 1000;

/// What tasks have of an actor. The actor ends once all copies are gone.
pub(crate) struct ActorEnd<'a> {
    calls: Arc<SenderEnd<'a>>,
    task: Arc<Task<'a>>,
}

impl<'a> Machine<'a, '_> {
    /// `s.actor(make)`
    pub(super) fn start_actor(&mut self, scope: &Arc<Scope<'a>>, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let (mut make, mut waiting) = (Value::Void, WAITING);
        for arg in args {
            let value = self.expr(&arg.value, env)?;
            match value {
                Value::Int(n) if (1..=1_000_000).contains(&n) => waiting = n,
                Value::Int(n) => return crash(arg.value.span, format!("`waiting` is from 1 to 1000000, and this is {n}")),
                value => make = value,
            }
        }
        let Some(make) = Parcel::pack(&make) else { return crash(span, "this uses a value that belongs to one task; this is a bug in Invar") };
        let (calls, inbox) = channel(self.hub.clone(), waiting as usize);
        match self.start_work(scope, span, move |machine| machine.act(&make, &inbox, span)) {
            Some(task) => Ok(Value::Actor(Arc::new(ActorEnd { calls, task }))),
            None => crash(span, "this scope has ended, so it cannot start an actor"),
        }
    }

    /// What the task of an actor does.
    fn act(&mut self, make: &Parcel<'a>, inbox: &ReceiverEnd<'a>, span: Span) -> Eval<'a> {
        let entity = self.call_value(&make.unpack(), Vec::new(), span)?;
        loop {
            let call = match self.wait(Wait::Tasks, |_| inbox.receive()) {
                Ok(Some(call)) => call.unpack(),
                Ok(None) => return Ok(Value::Void),
                Err(halt) => return self.halted(halt, span),
            };
            let Value::Tuple(call) = &call else { return unsupported(span, "this call") };
            let (ok, result) = match self.call_value(&call[0], vec![entity.clone()], span) {
                Ok(value) => (true, value),
                Err(Stop::Fail(error) | Stop::Leave(error, _)) => (false, error),
                Err(stop) => return Err(stop),
            };
            if let Value::Sender(reply) = &call[1] {
                let mut answer = Parcel::pack(&Value::Tuple(parts(vec![Value::Bool(ok), result])));
                if answer.is_none() {
                    return crash(span, "this result belongs to one task; this is a bug in Invar");
                }
                // There is always room for the only answer.
                _ = self.hub.look(|| reply.send(&mut answer));
            }
        }
    }

    /// `ask` and `tell`
    pub fn call_actor(&mut self, actor: &ActorEnd<'a>, name: &str, work: Value<'a>, span: Span) -> Eval<'a> {
        let is_own = self.token.is_inside(&actor.task.token);
        let wants_answer = name == "ask";
        if wants_answer && is_own {
            return crash(span, "this actor asks itself, so it would wait for ever");
        }
        let (reply, answer) = channel(self.hub.clone(), 1);
        let mut call = Parcel::pack(&Value::Tuple(parts(vec![work, if wants_answer { Value::Sender(reply) } else { Value::None }])));
        if call.is_none() {
            return crash(span, "this uses a value that belongs to one task; this is a bug in Invar");
        }
        let sent = if is_own {
            // Nobody else takes calls from it, so waiting for room would never end.
            match self.hub.look(|| actor.calls.send(&mut call)) {
                Some(_) => Ok(true),
                None => return crash(span, "too many calls are waiting for this actor, so it cannot tell itself more"),
            }
        } else {
            self.wait(Wait::Tasks, |_| actor.calls.send(&mut call))
        };
        if let Err(halt) = sent {
            return self.halted(halt, span);
        }
        // If the actor has ended, the call is still here, and with it the sender for the answer.
        drop(call);
        if !wants_answer {
            return Ok(Value::Void);
        }
        match self.wait(Wait::Tasks, |_| answer.receive()) {
            Ok(Some(answer)) => match answer.unpack() {
                Value::Tuple(answer) if answer[0].is_true() => Ok(answer[1].clone()),
                Value::Tuple(answer) => Err(Stop::Fail(answer[1].clone())),
                _ => unsupported(span, "this answer"),
            },
            Ok(None) => match self.wait(Wait::Tasks, |_| actor.task.outcome()) {
                Ok(outcome) => match &*outcome {
                    Outcome::Crashed(diag) => Err(Stop::Crash(diag.clone())),
                    _ => {
                        self.go_on()?;
                        crash(span, "this actor has ended, so it cannot answer")
                    }
                },
                Err(halt) => self.halted(halt, span),
            },
            Err(halt) => self.halted(halt, span),
        }
    }

    /// `race`, or `first_success` if errors do not count.
    pub fn race(&mut self, works: &[Value<'a>], is_first: bool, span: Span) -> Eval<'a> {
        if works.is_empty() {
            return crash(span, "there is nothing to run in this list");
        }
        // An error does not end the others by itself.
        let scope = Scope::new(self.hub.clone(), self.token.clone(), false);
        let guard = Guard(scope.clone());
        let outer = std::mem::replace(&mut self.token, scope.token.clone());
        let result: Result<Option<Arc<Outcome<'a>>>, Halt> = (|| {
            let mut tasks = Vec::new();
            for work in works {
                let Some(work) = Parcel::pack(work) else { return Ok(None) };
                let Some(task) = self.start_work(&scope, span, move |machine| machine.call_value(&work.unpack(), Vec::new(), span)) else { return Ok(None) };
                tasks.push(task);
            }
            self.wait(Wait::Tasks, |_| {
                let ended: Vec<_> = tasks.iter().filter_map(|t| t.outcome()).collect();
                let counts = |o: &Arc<Outcome<'a>>| is_first || !matches!(**o, Outcome::Failed(..));
                match ended.iter().find(|o| counts(o)) {
                    Some(found) => Some(Some(found.clone())),
                    None => (ended.len() == tasks.len()).then(|| ended.last().cloned()),
                }
            })
        })();
        self.token = outer;
        scope.cancel();
        let trouble = self.finish_scope(&scope);
        drop(guard);
        if let Some(Outcome::Crashed(diag)) = trouble.as_deref() {
            return Err(Stop::Crash(diag.clone()));
        }
        self.go_on()?;
        match result {
            Ok(Some(outcome)) => match &*outcome {
                Outcome::Done(value) => Ok(value.unpack()),
                Outcome::Failed(error, _) => Err(Stop::Fail(error.unpack())),
                Outcome::Crashed(diag) => Err(Stop::Crash(diag.clone())),
                Outcome::Cancelled | Outcome::Kept(_) => Err(Stop::Cancel),
            },
            Ok(None) => crash(span, "this uses a value that belongs to one task; this is a bug in Invar"),
            Err(halt) => self.halted(halt, span),
        }
    }
}
