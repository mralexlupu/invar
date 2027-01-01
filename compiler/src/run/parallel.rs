//! Runs scopes and tasks.

use super::*;
use crate::watch::Watched;
use std::sync::atomic::AtomicI64;
use super::turns::Wait;
use crate::tasks::{Halt, Lock, Outcome, Parcel, ReceiverEnd, STUCK, channel};

/// The most values that can wait in a channel.
const MAX_CAPACITY: i64 = 1_000_000;

/// Waits for the tasks of a scope even if the interpreter itself crashes, because they use what it holds.
pub(super) struct Guard<'a>(pub Arc<Scope<'a>>);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.cancel();
        self.0.wait_for_threads();
    }
}

impl<'a, 'o> Machine<'a, 'o> {
    /// Stops here if the task was cancelled.
    pub(super) fn go_on(&self) -> Eval<'a, ()> {
        match self.steps.get() {
            None => {}
            Some(0) => return Err(Stop::Cancel),
            Some(left) => self.steps.set(Some(left - 1)),
        }
        // An action happens completely or not at all, and it never waits, so it is left to finish.
        if !self.is_cleaning && self.marks.is_empty() && self.token.is_cancelled() { Err(Stop::Cancel) } else { Ok(()) }
    }

    pub(super) fn halted<T>(&self, halt: Halt, span: Span) -> Eval<'a, T> {
        match halt {
            Halt::Cancelled => Err(Stop::Cancel),
            Halt::Stuck => crash(span, STUCK),
        }
    }

    pub(super) fn scope(&mut self, name: &'a Name, body: &'a Block, span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let scope = Scope::new(self.hub.clone(), self.token.clone(), true);
        let guard = Guard(scope.clone());
        let outer = std::mem::replace(&mut self.token, scope.token.clone());
        let size = env.vars.len();
        bind(env, &name.text, Value::Scope(scope.clone()));
        let result = self.block(body, env);
        env.vars.truncate(size);
        self.token = outer;
        if result.is_err() {
            // The code left early, so nobody needs the tasks.
            scope.cancel();
        }
        let trouble = self.finish_scope(&scope);
        drop(guard);
        let kept = self.turns.take_error(&scope);
        match (trouble.as_deref(), result) {
            (_, Err(stop @ Stop::Crash(_))) => Err(stop),
            (Some(Outcome::Crashed(diag)), _) => {
                let mut diag = diag.clone();
                if diag.span == Span::default() {
                    diag.span = span;
                }
                Err(Stop::Crash(diag))
            }
            _ if !self.is_cleaning && self.token.is_cancelled() => Err(Stop::Cancel),
            (Some(Outcome::Kept(_)), result) => match kept {
                Some((error, place)) => Err(Stop::Leave(error, place)),
                None => result,
            },
            (Some(Outcome::Failed(error, place)), _) => Err(Stop::Leave(error.unpack(), *place)),
            (_, result) => result,
        }
    }

    pub(super) fn spawn(&mut self, scope: &Arc<Scope<'a>>, arg: &'a Expr, span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let function = self.expr(arg, env)?;
        let Some(work) = Parcel::pack(&function) else {
            return crash(arg.span, "this uses a value that belongs to one task; this is a bug in Invar");
        };
        match self.start_work(scope, span, move |machine| machine.call_value(&work.unpack(), Vec::new(), span)) {
            Some(task) => Ok(Value::Task(Rc::new(Started { task, kept: Watched::default() }))),
            None => crash(span, "this scope has ended, so it cannot start tasks"),
        }
    }

    /// Does this in a parallel task, with an interpreter of its own. Gives `None` if the scope has ended.
    /// Whoever calls this waits for the scope before it returns, whatever happens.
    pub(super) fn start_work(&mut self, scope: &Arc<Scope<'a>>, span: Span, work: impl FnOnce(&mut Self) -> Eval<'a> + Send) -> Option<Arc<crate::tasks::Task<'a>>> {
        let (sources, program, args, out, hub, quiet) = (self.sources, self.program, self.args.clone(), self.out.clone(), self.hub.clone(), self.quiet);
        let ids = self.next_id.clone();
        let run = move |token: &Arc<crate::tasks::Token>| {
            // Its windows would be nobody's, so the other end of the link is dropped at once.
            let (link, _) = crate::ui::connect(hub);
            let mut machine = Machine::new(sources, program, args, out, link);
            machine.token = token.clone();
            machine.next_id = ids;
            machine.is_task = true;
            machine.max_stack = MAX_TASK_STACK;
            machine.quiet = quiet;
            let result = work(&mut machine);
            let lost = || Outcome::Crashed(Box::new(Diag::new(span, "the result belongs to one task; this is a bug in Invar")));
            let outcome = match result {
                Ok(value) => Parcel::pack(&value).map_or_else(lost, Outcome::Done),
                Err(Stop::Fail(error) | Stop::Leave(error, _)) => Parcel::pack(&error).map_or_else(lost, |e| Outcome::Failed(e, span)),
                Err(Stop::Crash(diag)) => Outcome::Crashed(diag),
                Err(Stop::Cancel | Stop::Return(_) | Stop::Again(_) | Stop::Break | Stop::Continue) => Outcome::Cancelled,
            };
            // Saves the stores that the task opened.
            match machine.finish(None) {
                Some(problem) if !matches!(outcome, Outcome::Crashed(_)) => Outcome::Crashed(Box::new(problem)),
                _ => outcome,
            }
        };
        // SAFETY: `scope` or whoever else made it waits for every task before it returns, whatever happens. The program, its source and
        // the output live longer than this machine.
        unsafe { scope.start(run) }
    }

    pub fn call_task(&mut self, started: &Started<'a>, name: &str, span: Span) -> Eval<'a> {
        if name == "cancel" {
            started.task.cancel();
            return Ok(Value::Void);
        }
        match self.wait(Wait::Tasks, |_| started.task.outcome()) {
            Ok(outcome) => match &*outcome {
                Outcome::Done(value) => Ok(value.unpack()),
                Outcome::Failed(error, _) => Err(Stop::Fail(error.unpack())),
                Outcome::Kept(_) => match started.kept.borrow().clone() {
                    Some(result) => result.map_err(Stop::Fail),
                    None => crash(span, "this task lost its result; this is a bug in Invar"),
                },
                Outcome::Cancelled => {
                    // Maybe a time limit ended both this code and the task.
                    self.go_on()?;
                    crash(span, "this task was cancelled, so it has no result")
                }
                Outcome::Crashed(diag) => Err(Stop::Crash(diag.clone())),
            },
            Err(halt) => self.halted(halt, span),
        }
    }

    fn receive(&mut self, end: &ReceiverEnd<'a>, span: Span) -> Eval<'a, Option<Value<'a>>> {
        match self.next_parcel(end) {
            Ok(parcel) => Ok(parcel.map(|p| p.unpack())),
            Err(halt) => self.halted(halt, span),
        }
    }

    pub fn call_channel(&mut self, end: &Value<'a>, name: &str, value: &Value<'a>, span: Span) -> Eval<'a> {
        match (end, name) {
            (Value::Sender(end), "close") => {
                end.close();
                Ok(Value::Void)
            }
            (Value::Sender(end), _) => {
                let mut parcel = Parcel::pack(value);
                if parcel.is_none() {
                    return unsupported(span, "sending this");
                }
                match self.wait(Wait::Tasks, |_| end.send(&mut parcel)) {
                    Ok(true) => Ok(Value::Void),
                    Ok(false) => crash(span, "this channel is closed, so nothing can be sent"),
                    Err(halt) => self.halted(halt, span),
                }
            }
            (Value::Receiver(end), _) => Ok(self.receive(end, span)?.unwrap_or(Value::None)),
            _ => unsupported(span, "this"),
        }
    }

    pub(super) fn make_shared(&mut self, value: Value<'a>, is_mutex: bool, span: Span) -> Eval<'a> {
        match (&value, Parcel::pack(&value)) {
            (Value::Int(n), _) if !is_mutex => Ok(Value::Atomic(Arc::new(AtomicI64::new(*n)))),
            (_, Some(parcel)) if is_mutex => Ok(Value::Mutex(Lock::new(self.hub.clone(), parcel))),
            _ => unsupported(span, "sharing this"),
        }
    }

    pub fn call_mutex(&mut self, lock: &Arc<Lock<'a>>, name: &str, arg: &Value<'a>, span: Span) -> Eval<'a> {
        if name == "get" {
            return Ok(lock.value().unpack());
        }
        if lock.is_held_around(&self.token) {
            return crash(span, "this `Mutex` is already being changed by the code around this, so it would wait for itself");
        }
        // Everything that the change does, also in tasks that it starts, is known by this token.
        let own = Token::new(Some(self.token.clone()));
        if let Err(halt) = self.wait(Wait::Tasks, |_| lock.take(&own)) {
            return self.halted(halt, span);
        }
        let result = if name == "set" {
            Ok((arg.clone(), Value::Void))
        } else {
            let outer = std::mem::replace(&mut self.token, own);
            let result = self.call_value(arg, vec![lock.value().unpack()], span);
            self.token = outer;
            match result {
                Ok(Value::Tuple(pair)) if name == "update_with" && pair.len() == 2 => Ok((pair[0].clone(), pair[1].clone())),
                Ok(new) => Ok((new, Value::Void)),
                Err(stop) => Err(stop),
            }
        };
        let packed = result.as_ref().ok().map(|(new, _)| Parcel::pack(new));
        let is_lost = matches!(packed, Some(None));
        lock.release(packed.flatten());
        let (_, given) = result?;
        if is_lost { unsupported(span, "sharing this") } else { Ok(given) }
    }

    pub fn make_channel(&mut self, capacity: i64, span: Span) -> Eval<'a> {
        if !(1..=MAX_CAPACITY).contains(&capacity) {
            return crash(span, format!("the capacity of a channel is from 1 to {MAX_CAPACITY}, and this is {capacity}"));
        }
        let (sender, receiver) = channel(self.hub.clone(), capacity as usize);
        Ok(Value::Tuple(parts(vec![Value::Sender(sender), Value::Receiver(receiver)])))
    }

    /// `for x in receiver`
    pub(super) fn for_received(&mut self, receiver: &Value<'a>, pattern: &'a Pattern, body: &'a Block, span: Span, env: &mut Env<'a>) -> Eval<'a, ()> {
        let Value::Receiver(end) = receiver else { return unsupported(span, "this loop") };
        loop {
            let Some(item) = self.receive(end, span)? else { return Ok(()) };
            let size = env.vars.len();
            self.matches(pattern, &item, env)?;
            let result = self.block(body, env);
            env.vars.truncate(size);
            match result {
                Ok(_) | Err(Stop::Continue) => {}
                Err(Stop::Break) => return Ok(()),
                Err(stop) => return Err(stop),
            }
        }
    }

    pub fn walk(&mut self, folder: &str) -> Eval<'a> {
        let (folder, token) = (folder.to_string(), self.token.clone());
        let found = self.blocking(move || find_files(folder, &token));
        self.go_on()?;
        Ok(Value::list(found.into_iter().map(Value::text).collect()))
    }
}

pub(crate) fn call_atomic<'a>(number: &AtomicI64, name: &str, first: &Value<'a>, second: &Value<'a>, span: Span) -> Eval<'a> {
    use Ordering::SeqCst;
    let add = |n: i64| match number.try_update(SeqCst, SeqCst, |old| old.checked_add(n)) {
        Ok(old) => Ok(old + n),
        Err(_) => crash(span, "the result is too large for its type"),
    };
    Ok(match (name, first, second) {
        ("get", ..) => Value::Int(number.load(SeqCst)),
        ("next", ..) => Value::Int(add(1)?),
        ("set", Value::Int(n), _) => {
            number.store(*n, SeqCst);
            Value::Void
        }
        ("add", Value::Int(n), _) => {
            add(*n)?;
            Value::Void
        }
        ("replace", Value::Int(old), Value::Int(new)) => Value::Bool(number.compare_exchange(*old, *new, SeqCst, SeqCst).is_ok()),
        _ => return unsupported(span, "this"),
    })
}

/// Every file in a folder and the folders inside it, in the order of their names.
fn find_files(folder: String, token: &Token) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![std::path::PathBuf::from(folder)];
    while let Some(folder) = folders.pop()
        && !token.is_cancelled()
    {
        // One that cannot be read counts as empty.
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut inside = Vec::new();
        for entry in entries {
            // A link to a folder could lead back here, so links are not followed.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => inside.push(entry.path()),
                Ok(kind) if kind.is_file() => found.extend(entry.path().to_str().map(String::from)),
                _ => {}
            }
        }
        folders.extend(inside.into_iter().rev());
    }
    found
}
