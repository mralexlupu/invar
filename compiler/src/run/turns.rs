//! Tasks that take turns on one thread.
//!
//! Each has a stack of its own. It runs until it has to wait, and then gives its turn away, so nothing changes in the
//! middle of code that does not wait. Only the code on the thread's first stack gives out turns, and only while it waits
//! itself. A task that waits looks again, in each of its turns, whether it can go on.

use super::*;
use crate::foreign::{Attendance, Call, News, Relay};
use crate::tasks::{Halt, Outcome, Task};
use corosensei::{Coroutine, CoroutineResult, Yielder, stack::DefaultStack};
use crate::watch::Watched;
use std::time::{Duration, Instant};

/// How long a task may go on when it never has to wait, such as while a channel is always full.
const TURN: Duration = Duration::from_millis(8);

type Pause = Yielder<*mut (), ()>;

struct Routine<'a> {
    coroutine: Coroutine<*mut (), (), ()>,
    context: Context<'a>,
}

/// What the machine holds for the code that is running. It is swapped when another task gets its turn.
struct Context<'a> {
    token: Arc<Token>,
    is_cleaning: bool,
    stack_base: usize,
    max_stack: usize,
    foreign_stop: Option<Stop<'a>>,
    foreign_at: Span,
    /// Where to give the turn away. Null on the thread's first stack.
    pause: *const Pause,
}

pub(super) struct Turns<'a> {
    /// `None` for the one that runs.
    routines: Vec<Option<Routine<'a>>>,
    pause: *const Pause,
    /// Grows whenever a task got something done.
    pub done: u64,
    since: Instant,
    /// What the tasks wait for, as far as this round has shown.
    waits_outside: bool,
    alarm: Option<Instant>,
    /// Errors that end a scope: which one, the error, and where its task was started.
    errors: Vec<(*const Scope<'a>, Value<'a>, Span)>,
}

impl Default for Turns<'_> {
    fn default() -> Self {
        Turns {
            routines: Vec::new(),
            pause: std::ptr::null(),
            done: 0,
            since: Instant::now(),
            waits_outside: false,
            alarm: None,
            errors: Vec::new(),
        }
    }
}

impl<'a> Turns<'a> {
    /// The error of a task on this thread that ended a scope.
    pub fn take_error(&mut self, scope: &Arc<Scope<'a>>) -> Option<(Value<'a>, Span)> {
        let found = self.errors.iter().position(|(s, ..)| *s == Arc::as_ptr(scope))?;
        let (_, error, span) = self.errors.remove(found);
        Some((error, span))
    }

    /// Makes sure that whoever waits now looks again at this time.
    pub fn look_again_at(&mut self, time: Instant) {
        self.alarm = Some(self.alarm.map_or(time, |t| t.min(time)));
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Wait {
    /// For other tasks. Cancelling ends it.
    Tasks,
    /// For other tasks, until they are done.
    End,
    /// For the user. Cancelling ends it.
    User,
    /// For something outside the program that always comes to an end.
    Outside,
}

impl<'a, 'o> Machine<'a, 'o> {
    /// Waits until `ready` gives something, while other tasks run. `ready` must not drop what came through a channel.
    pub(super) fn wait<T>(&mut self, wait: Wait, mut ready: impl FnMut(&mut Self) -> Option<T>) -> Result<T, Halt> {
        let hub = self.hub.clone();
        let is_first = self.turns.pause.is_null();
        let can_cancel = matches!(wait, Wait::Tasks | Wait::User);
        loop {
            // First of all, so that a cancelled task takes nothing more. In `defer` it still may.
            if can_cancel && !self.is_cleaning && self.token.is_cancelled() {
                return Err(Halt::Cancelled);
            }
            let seen = hub.changes();
            if is_first {
                (self.turns.waits_outside, self.turns.alarm) = (false, None);
            }
            if can_cancel && let Some(deadline) = self.token.deadline() {
                self.turns.look_again_at(deadline);
            }
            if let Some(value) = hub.look(|| ready(self)) {
                self.turns.done += 1;
                if self.turns.since.elapsed() > TURN {
                    if is_first { self.round() } else { self.pause() }
                    self.turns.since = Instant::now();
                }
                return Ok(value);
            }
            if can_cancel && self.token.is_cancelled() {
                return Err(Halt::Cancelled);
            }
            self.turns.waits_outside |= matches!(wait, Wait::User | Wait::Outside);
            if !is_first {
                self.pause();
                continue;
            }
            let done = self.turns.done;
            self.round();
            // The user sees the latest screen by now. This looks for events again after every step.
            if self.turns.done == done && wait == Wait::User && self.search_while_idle() {
                continue;
            }
            if self.turns.done == done && hub.sleep(seen, self.turns.waits_outside, self.turns.alarm, !self.is_task) {
                return Err(Halt::Stuck);
            }
        }
    }

    /// Waits for every task of a scope. Gives what went wrong, if anything did.
    pub(super) fn finish_scope(&mut self, scope: &Arc<Scope<'a>>) -> Option<Arc<Outcome<'a>>> {
        loop {
            match self.wait(Wait::End, |_| scope.end()) {
                Ok(trouble) => return trouble,
                Err(_) => scope.give_up(),
            }
        }
    }

    /// Does something that may take long, but does not need the interpreter. Other tasks run meanwhile.
    pub(crate) fn blocking<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static) -> T {
        if self.turns.pause.is_null() && self.turns.routines.is_empty() {
            return work();
        }
        let work = Arc::new(Mutex::new(Some(work)));
        let result = Arc::new(Mutex::new(None));
        let (theirs, slot, hub) = (work.clone(), result.clone(), self.hub.clone());
        let thread = std::thread::Builder::new().spawn(move || {
            let work = theirs.lock().unwrap_or_else(|e| e.into_inner()).take();
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work.map(|work| work())));
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(done);
            hub.poke();
        });
        if thread.is_err() {
            // There are too many threads, so it has to happen here.
            let work = work.lock().unwrap_or_else(|e| e.into_inner()).take();
            return work.expect("no thread took it")();
        }
        loop {
            let done = self.wait(Wait::Outside, |_| result.lock().unwrap_or_else(|e| e.into_inner()).take());
            match done {
                Ok(Ok(value)) => return value.expect("the thread took it"),
                Ok(Err(panic)) => std::panic::resume_unwind(panic),
                Err(_) => {}
            }
        }
    }

    /// Whether no other task exists that could go on while this code does something.
    pub(super) fn is_alone(&self) -> bool {
        self.turns.pause.is_null() && self.turns.routines.is_empty() && self.hub.is_alone()
    }

    /// Calls a C function that may take long on a thread of its own. Other tasks run meanwhile, and so do functions of
    /// the program that C calls, in this task.
    pub(super) fn call_apart(&mut self, call: &mut Call<'a>) {
        let relay = Relay::new(self.hub.clone());
        let (theirs, errand) = (relay.clone(), call.errand());
        let this: *mut Self = self;
        if std::thread::Builder::new().stack_size(crate::TASK_STACK).spawn(move || theirs.run(errand)).is_err() {
            // There are too many threads, so it has to happen here.
            // SAFETY: as in `call_foreign`.
            return unsafe { call.run(this.cast()) };
        }
        let _attendance = Attendance(relay.clone());
        loop {
            match self.wait(Wait::Outside, |_| relay.news()) {
                // SAFETY: C waits for this, and nothing else uses the machine meanwhile.
                Ok(News::Asks(request)) => unsafe { relay.serve(request, (&raw mut *self).cast()) },
                Ok(News::Done(error)) => return call.set_last_error(error),
                Err(_) => {}
            }
        }
    }

    /// `s.start(function)`: a task that takes turns with this code. It gets its first turn when this code waits.
    pub(super) fn start(&mut self, scope: &Arc<Scope<'a>>, function: Value<'a>, span: Span) -> Eval<'a> {
        self.start_with(scope, move |machine| machine.call_value(&function, Vec::new(), span), span)
    }

    /// As `start`, for work that is not a function of the program.
    pub(super) fn start_with(&mut self, scope: &Arc<Scope<'a>>, work: impl FnOnce(&mut Self) -> Eval<'a> + 'a, span: Span) -> Eval<'a> {
        let stack = match DefaultStack::new(crate::TASK_STACK) {
            Ok(stack) => stack,
            Err(error) => return crash(span, format!("cannot start a task: {error}")),
        };
        let Some(task) = scope.start_local() else {
            return crash(span, "this scope has ended, so it cannot start tasks");
        };
        let context = Context {
            token: task.token.clone(),
            is_cleaning: false,
            stack_base: 0,
            max_stack: MAX_TASK_STACK,
            foreign_stop: None,
            foreign_at: span,
            pause: std::ptr::null(),
        };
        let started = Rc::new(Started { task: task.clone(), kept: Watched::default() });
        let (own, own_scope) = (started.clone(), scope.clone());
        let body = move |pause: &Pause, machine: *mut ()| {
            // SAFETY: `round` passes its own machine, which stays where it is while it has tasks. Whoever gave this task
            // its turn does not touch the machine until the turn is over.
            let machine = unsafe { &mut *machine.cast::<Machine<'a, 'o>>() };
            machine.turns.pause = pause;
            machine.stack_base = stack_address();
            let result = match machine.go_on() {
                Ok(()) => work(machine),
                Err(stop) => Err(stop),
            };
            machine.end_task(&task, &own, &own_scope, result, span);
        };
        // SAFETY: what `body` refers to lives as long as the machine, which drops this first. No task moves to another
        // thread, because the machine does not.
        let coroutine = unsafe { Coroutine::with_stack_unchecked(stack, body) };
        self.turns.routines.push(Some(Routine { coroutine, context }));
        Ok(Value::Task(started))
    }

    fn end_task(&mut self, task: &Task<'a>, started: &Started<'a>, scope: &Arc<Scope<'a>>, result: Eval<'a>, span: Span) {
        self.turns.done += 1;
        match result {
            Ok(value) => {
                *started.kept.borrow_mut() = Some(Ok(value));
                task.finish(Outcome::Kept(false));
            }
            Err(Stop::Fail(error) | Stop::Leave(error, _)) => {
                *started.kept.borrow_mut() = Some(Err(error.clone()));
                let is_window = self.is_window_scope(scope);
                if is_window && !task.token.is_cancelled() {
                    self.report(&error);
                }
                if task.finish(Outcome::Kept(true)) {
                    self.turns.errors.push((Arc::as_ptr(scope), error, span));
                }
            }
            Err(Stop::Crash(diag)) => {
                task.finish(Outcome::Crashed(diag));
            }
            Err(Stop::Cancel | Stop::Return(_) | Stop::Again(_) | Stop::Break | Stop::Continue) => {
                task.finish(Outcome::Cancelled);
            }
        }
    }

    /// Gives the turn away.
    fn pause(&mut self) {
        let pause = self.turns.pause;
        // The others use the machine meanwhile, so the compiler must not assume that it stays the same.
        std::hint::black_box(&mut *self);
        // SAFETY: this is the running task's own, which lives on its stack.
        unsafe { (*pause).suspend(()) };
        std::hint::black_box(&mut *self);
    }

    /// Gives every task a turn.
    fn round(&mut self) {
        let mut next = 0;
        // Tasks can start more tasks, which come last.
        while next < self.turns.routines.len() {
            if let Some(mut routine) = self.turns.routines[next].take() {
                self.turns.since = Instant::now();
                self.swap(&mut routine.context);
                let this: *mut Self = self;
                let result = routine.coroutine.resume(this.cast());
                self.swap(&mut routine.context);
                if let CoroutineResult::Yield(()) = result {
                    self.turns.routines[next] = Some(routine);
                }
            }
            next += 1;
        }
        self.turns.routines.retain(Option::is_some);
    }

    fn swap(&mut self, other: &mut Context<'a>) {
        use std::mem::swap;
        swap(&mut self.token, &mut other.token);
        swap(&mut self.is_cleaning, &mut other.is_cleaning);
        swap(&mut self.stack_base, &mut other.stack_base);
        swap(&mut self.max_stack, &mut other.max_stack);
        swap(&mut self.foreign_stop, &mut other.foreign_stop);
        swap(&mut self.foreign_at, &mut other.foreign_at);
        swap(&mut self.turns.pause, &mut other.pause);
    }
}
