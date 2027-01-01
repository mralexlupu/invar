//! What tasks that run at the same time share: scopes, results and channels.
//!
//! A parallel task has a thread and an interpreter of its own, and can have more tasks inside it that take turns. Values that cross from one to another are shared if
//! nothing in them can change, and copied if they hold closures. So nothing that can change is ever shared. Everything here is guarded by one lock, the hub's. A task waits until something changes
//! and then looks again whether it can go on.

use crate::diag::{Diag, Span};
use crate::ast::{Body, Name};
use crate::check::Captures;
use crate::value::{Env, Func, Kinds, Plain, Slot, Table, Value, parts};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// A value on its way to another task.
#[derive(Clone)]
pub(crate) enum Parcel<'a> {
    /// Shared, not copied.
    Plain(Plain<'a>),
    // What holds a closure is copied, because a closure and its variables belong to one thread.
    List(Vec<Parcel<'a>>),
    Map(Vec<(Parcel<'a>, Parcel<'a>)>),
    Tuple(Vec<Parcel<'a>>),
    Ordered(usize, Vec<Parcel<'a>>),
    Entry(Box<(Parcel<'a>, Parcel<'a>)>),
    Data(usize, Vec<Parcel<'a>>),
    Enum(usize, usize, Vec<Parcel<'a>>),
    Distinct(usize, Box<Parcel<'a>>),
    Closure(Box<PackedClosure<'a>>),
    /// A declared function.
    Function(usize),
    /// `f.then(g)`, or with `false` `f.partial(value)`.
    Joined(bool, Box<(Parcel<'a>, Parcel<'a>)>),
}

/// The code of a closure, which tasks share, and copies of what it uses.
#[derive(Clone)]
pub(crate) struct PackedClosure<'a> {
    params: &'a [Name],
    body: &'a Body,
    used: &'a Captures,
    vars: Vec<(&'a str, Parcel<'a>)>,
    this: Option<Parcel<'a>>,
    kinds: Kinds<'a>,
}

impl<'a> PackedClosure<'a> {
    pub fn pack(params: &'a [Name], body: &'a Body, used: &'a Captures, env: &Env<'a>) -> Option<Self> {
        let pack = |name: &'a String| {
            let (_, slot) = env.vars.iter().rev().find(|(n, _)| n == name)?;
            Some((name.as_str(), Parcel::pack(&slot.borrow())?))
        };
        let this = if used.this { Some(Parcel::pack(env.this.as_ref()?)?) } else { None };
        Some(PackedClosure { params, body, used, vars: used.names.iter().map(pack).collect::<Option<_>>()?, this, kinds: env.kinds.clone() })
    }

    pub fn unpack(&self) -> Value<'a> {
        let vars = self.vars.iter().map(|(name, parcel)| (*name, Slot::new(parcel.unpack().into()))).collect();
        let env = Env { vars, this: self.this.as_ref().map(Parcel::unpack), kinds: self.kinds.clone() };
        Value::Func(Rc::new(Func::Closure { params: self.params, body: self.body, used: Some(self.used), env }))
    }
}

impl<'a> Parcel<'a> {
    /// `None` for what belongs to one task. The checker has ruled that out.
    pub fn pack(value: &Value<'a>) -> Option<Parcel<'a>> {
        if let Some(plain) = Plain::new(value) {
            return Some(Parcel::Plain(plain));
        }
        let all = |items: &[Value<'a>]| items.iter().map(Parcel::pack).collect::<Option<Vec<_>>>();
        Some(match value {
            Value::List(items) => Parcel::List(all(items)?),
            Value::Map(map) => Parcel::Map(map.entries().iter().map(|(k, v)| Some((Parcel::pack(k)?, Parcel::pack(v)?))).collect::<Option<_>>()?),
            Value::Tuple(items) => Parcel::Tuple(all(items)?),
            Value::Ordered(kind, items) => Parcel::Ordered(*kind, all(items)?),
            Value::Entry(entry) => Parcel::Entry(Box::new((Parcel::pack(&entry.0)?, Parcel::pack(&entry.1)?))),
            Value::Data(id, items) => Parcel::Data(*id, all(items)?),
            Value::Enum(id, variant, items) => Parcel::Enum(*id, *variant, all(items)?),
            Value::Distinct(id, inner) => Parcel::Distinct(*id, Box::new(Parcel::pack(inner)?)),
            Value::Func(func) => match &**func {
                Func::Closure { params, body, used: Some(used), env } => Parcel::Closure(Box::new(PackedClosure::pack(params, body, used, env)?)),
                Func::Declared(id, None) => Parcel::Function(*id),
                Func::Joined(a, b) => Parcel::Joined(true, Box::new((Parcel::pack(a)?, Parcel::pack(b)?))),
                Func::Partial(a, b) => Parcel::Joined(false, Box::new((Parcel::pack(a)?, Parcel::pack(b)?))),
                _ => return None,
            },
            // Functions are not keys, so a set is either plain or cannot go.
            _ => return None,
        })
    }

    pub fn unpack(&self) -> Value<'a> {
        let all = |items: &[Parcel<'a>]| parts(items.iter().map(Parcel::unpack).collect());
        match self {
            Parcel::Plain(plain) => plain.value(),
            Parcel::List(items) => Value::List(all(items)),
            Parcel::Map(entries) => {
                let mut map = Table::default();
                for (key, value) in entries {
                    map.set(key.unpack(), value.unpack());
                }
                Value::Map(Arc::new(map))
            }
            Parcel::Tuple(items) => Value::Tuple(all(items)),
            Parcel::Ordered(kind, items) => Value::Ordered(*kind, all(items)),
            Parcel::Entry(entry) => Value::Entry(Arc::new((entry.0.unpack(), entry.1.unpack()))),
            Parcel::Data(id, items) => Value::Data(*id, all(items)),
            Parcel::Enum(id, variant, items) => Value::Enum(*id, *variant, all(items)),
            Parcel::Distinct(id, inner) => Value::Distinct(*id, Arc::new(inner.unpack())),
            Parcel::Closure(closure) => closure.unpack(),
            Parcel::Joined(both, parts) => {
                let (a, b) = (parts.0.unpack(), parts.1.unpack());
                Value::Func(Rc::new(if *both { Func::Joined(a, b) } else { Func::Partial(a, b) }))
            }
            Parcel::Function(id) => Value::Func(Rc::new(Func::Declared(*id, None))),
        }
    }
}

/// Says whether some work should stop. It also stops when the work around it does.
pub(crate) struct Token {
    cancelled: AtomicBool,
    /// When it stops by itself.
    until: Option<Instant>,
    outer: Option<Arc<Token>>,
}

impl Token {
    pub fn new(outer: Option<Arc<Token>>) -> Arc<Token> {
        Arc::new(Token { cancelled: AtomicBool::new(false), until: None, outer })
    }
    pub fn until(outer: Arc<Token>, until: Instant) -> Arc<Token> {
        Arc::new(Token { cancelled: AtomicBool::new(false), until: Some(until), outer: Some(outer) })
    }
    /// The first moment at which this stops by itself.
    pub fn deadline(&self) -> Option<Instant> {
        let outer = self.outer.as_ref().and_then(|t| t.deadline());
        self.until.map_or(outer, |own| Some(outer.map_or(own, |o| o.min(own))))
    }
    /// Whether this belongs to work that `other` stands for, or to something inside it.
    pub fn is_inside(&self, other: &Token) -> bool {
        std::ptr::eq(self, other) || self.outer.as_ref().is_some_and(|t| t.is_inside(other))
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.until.is_some_and(|until| Instant::now() >= until) || self.outer.as_ref().is_some_and(|t| t.is_cancelled())
    }
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    /// Threads that are computing, with the program's own code.
    running: usize,
    /// Threads that waited, and can go on as soon as fewer are running.
    returning: usize,
    /// Tasks that have not started.
    queue: VecDeque<Job>,
    /// Threads that ended a task and wait for another, and the tasks that they are about to take.
    idle: usize,
    handed: VecDeque<Job>,
    waiting: usize,
    /// How many of those wait for something outside the program, such as a user or a file.
    outside: usize,
    /// How often something changed, and how many of those that wait have looked since the last time.
    changes: u64,
    looked: usize,
}

/// Decides which tasks run.
pub(crate) struct Hub {
    state: Mutex<State>,
    changed: Condvar,
    /// A thread without a task got one.
    hired: Condvar,
    limit: usize,
    own: Weak<Hub>,
}

/// How long a thread waits for another task. Starting a new one takes longer than most small tasks.
const PATIENCE: Duration = Duration::from_millis(500);

/// Why waiting ended without a result.
pub(crate) enum Halt {
    Cancelled,
    /// Every task waits for another.
    Stuck,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        let limit = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
        Arc::new_cyclic(|own| Hub {
            state: Mutex::new(State { running: 1, ..State::default() }),
            changed: Condvar::new(),
            hired: Condvar::new(),
            limit,
            own: own.clone(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, state: &mut State) {
        state.changes += 1;
        state.looked = 0;
        self.changed.notify_all();
    }

    /// Starts tasks while there is room.
    fn start_more(&self, state: &mut State) {
        while state.running + state.returning < self.limit
            && let Some(job) = state.queue.pop_front()
        {
            if state.idle > 0 {
                state.idle -= 1;
                state.running += 1;
                state.handed.push_back(job);
                self.hired.notify_one();
                continue;
            }
            let job = Arc::new(Mutex::new(Some(job)));
            let own = job.clone();
            let hub = self.own.upgrade().expect("in use");
            let run = move || {
                let job = locked(&own).take();
                if let Some(job) = job {
                    job();
                    while let Some(job) = hub.next_job() {
                        job();
                    }
                }
            };
            if let Err(error) = std::thread::Builder::new().stack_size(crate::TASK_STACK).spawn(run) {
                if state.running + state.returning == 0 {
                    // Nothing is left that could free a thread, so waiting would never end.
                    eprintln!("error: cannot start a thread: {error}");
                    std::process::exit(1);
                }
                // There are too many threads. This is tried again when a task ends or waits.
                state.queue.extend(locked(&job).take());
                return;
            }
            state.running += 1;
        }
    }

    /// How many tasks can compute at a time.
    pub fn cores(&self) -> usize {
        self.limit
    }

    /// Waits a moment for another task, for a thread that ended one.
    fn next_job(&self) -> Option<Job> {
        let mut state = self.lock();
        state.idle += 1;
        let until = Instant::now() + PATIENCE;
        loop {
            if let Some(job) = state.handed.pop_front() {
                return Some(job);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                state.idle -= 1;
                return None;
            }
            state = self.hired.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Whether the thread that asks is the only one.
    pub fn is_alone(&self) -> bool {
        let state = self.lock();
        state.running + state.returning + state.waiting == 1 && state.queue.is_empty()
    }

    pub fn changes(&self) -> u64 {
        self.lock().changes
    }

    /// Tries to do something that others may be waiting for. It runs while everything here is locked, so it must not
    /// drop values that came through a channel.
    pub fn look<T>(&self, ready: impl FnOnce() -> Option<T>) -> Option<T> {
        let mut state = self.lock();
        let result = ready();
        if result.is_some() {
            self.change(&mut state);
        }
        result
    }

    /// Lets this thread wait until something changes, if nothing has since there were `seen` changes. It also ends at a
    /// given time. Returns true if nothing will ever change, because every thread waits for another.
    /// An `urgent` thread goes on at once, even while others use every core.
    pub fn sleep(&self, seen: u64, outside: bool, until: Option<Instant>, urgent: bool) -> bool {
        let mut state = self.lock();
        if state.changes != seen {
            return false;
        }
        let outside = usize::from(outside || until.is_some());
        state.running -= 1;
        state.waiting += 1;
        state.looked += 1;
        state.outside += outside;
        self.start_more(&mut state);
        // Others may be waiting for room to go on.
        self.changed.notify_all();
        let is_stuck = loop {
            if state.changes != seen {
                break false;
            }
            if state.running + state.returning + state.outside == 0 && state.queue.is_empty() && state.looked == state.waiting {
                break true;
            }
            state = match until.map(|t| t.saturating_duration_since(Instant::now())) {
                Some(left) if left.is_zero() => break false,
                Some(left) => self.changed.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0,
                None => self.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        };
        if state.changes == seen {
            state.looked -= 1;
        }
        state.waiting -= 1;
        state.outside -= outside;
        state.returning += 1;
        while !urgent && state.running >= self.limit {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.returning -= 1;
        state.running += 1;
        is_stuck
    }

    /// Lets everyone who waits look again.
    pub fn poke(&self) {
        self.update(|| ());
    }

    /// Does something that others may be waiting for. The same rule holds as for `look`.
    fn update<T>(&self, change: impl FnOnce() -> T) -> T {
        let mut state = self.lock();
        let result = change();
        self.change(&mut state);
        result
    }
}

/// How a task ended.
pub(crate) enum Outcome<'a> {
    Done(Parcel<'a>),
    /// With an error, and where it was started.
    Failed(Parcel<'a>, Span),
    /// A task on the same thread keeps its result or error there. The second value says whether it is an error.
    Kept(bool),
    Cancelled,
    /// With a bug in the program.
    Crashed(Box<Diag>),
}

/// A task that was started.
pub(crate) struct Task<'a> {
    scope: Arc<Scope<'a>>,
    /// It takes turns with the code that started it, on the same thread.
    is_local: bool,
    pub token: Arc<Token>,
    outcome: Mutex<Option<Arc<Outcome<'a>>>>,
}

/// A `scope` that is running.
pub(crate) struct Scope<'a> {
    hub: Arc<Hub>,
    /// An error in one task ends them all.
    is_strict: bool,
    pub token: Arc<Token>,
    inner: Mutex<Inner<'a>>,
}

#[derive(Default)]
struct Inner<'a> {
    /// Tasks that are not done, on other threads and on the scope's own.
    open: usize,
    local: usize,
    ended: bool,
    /// The first thing that went wrong.
    trouble: Option<Arc<Outcome<'a>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl<'a> Scope<'a> {
    pub fn new(hub: Arc<Hub>, outer: Arc<Token>, is_strict: bool) -> Arc<Scope<'a>> {
        Arc::new(Scope { hub, is_strict, token: Token::new(Some(outer)), inner: Mutex::default() })
    }

    /// Starts a task, or gives `None` if the scope has ended.
    ///
    /// # Safety
    /// Whatever `work` refers to must live until `end` has given something, or `wait_for_threads` has returned.
    pub unsafe fn start<'w>(self: &Arc<Scope<'a>>, work: impl FnOnce(&Arc<Token>) -> Outcome<'a> + Send + 'w) -> Option<Arc<Task<'a>>>
    where
        'a: 'w,
    {
        let task = Arc::new(Task { scope: self.clone(), is_local: false, token: Token::new(Some(self.token.clone())), outcome: Mutex::new(None) });
        let own = task.clone();
        let job: Box<dyn FnOnce() + Send + 'w> = Box::new(move || {
            let run = std::panic::AssertUnwindSafe(|| if own.token.is_cancelled() { drop(work); Outcome::Cancelled } else { work(&own.token) });
            let outcome = std::panic::catch_unwind(run).unwrap_or_else(|_| {
                Outcome::Crashed(Box::new(Diag::new(Span::default(), "the interpreter crashed; this is a bug in Invar")))
            });
            // From here on, nothing of `work` is left.
            own.finish(outcome);
        });
        // SAFETY: `work` is gone before the task counts as done, and the caller keeps what it refers to until then.
        let job: Job = unsafe { std::mem::transmute(job) };
        let mut state = self.hub.lock();
        let mut inner = locked(&self.inner);
        if inner.ended {
            drop((inner, state));
            // Dropping the job also drops values, which may need the lock.
            return None;
        }
        inner.open += 1;
        state.queue.push_back(job);
        self.hub.start_more(&mut state);
        Some(task)
    }

    pub fn cancel(&self) {
        self.hub.update(|| self.token.cancelled.store(true, Ordering::Release));
    }

    /// Adds a task that runs on the scope's own thread, or gives `None` if the scope has ended.
    pub fn start_local(self: &Arc<Scope<'a>>) -> Option<Arc<Task<'a>>> {
        let _state = self.hub.lock();
        let mut inner = locked(&self.inner);
        if inner.ended {
            return None;
        }
        inner.local += 1;
        Some(Arc::new(Task { scope: self.clone(), is_local: true, token: Token::new(Some(self.token.clone())), outcome: Mutex::new(None) }))
    }

    /// Ends the scope if every task is done, and gives what went wrong, if anything did.
    pub fn end(&self) -> Option<Option<Arc<Outcome<'a>>>> {
        let mut inner = locked(&self.inner);
        (inner.open + inner.local == 0).then(|| {
            inner.ended = true;
            inner.trouble.clone()
        })
    }

    pub fn has_trouble(&self) -> bool {
        locked(&self.inner).trouble.is_some()
    }

    /// The tasks wait for each other. Stopping them is the only way out.
    pub fn give_up(&self) {
        self.hub.update(|| {
            locked(&self.inner).trouble.get_or_insert_with(|| Arc::new(Outcome::Crashed(Box::new(Diag::new(Span::default(), STUCK)))));
            self.token.cancelled.store(true, Ordering::Release);
        });
    }

    /// For when the interpreter itself crashed: holds this thread until no other uses what it is about to drop.
    pub fn wait_for_threads(&self) {
        loop {
            let seen = self.hub.changes();
            if locked(&self.inner).open == 0 {
                return;
            }
            self.hub.sleep(seen, true, None, true);
        }
    }
}

pub(crate) const STUCK: &str = "every task is waiting for another one, so none of them can go on";

impl<'a> Task<'a> {
    /// Returns whether this is why the scope ends.
    pub fn finish(&self, outcome: Outcome<'a>) -> bool {
        let outcome = Arc::new(outcome);
        // What is replaced is dropped after the lock is gone.
        let mut _old = None;
        let mut state = self.scope.hub.lock();
        let matters = {
            let mut inner = locked(&self.scope.inner);
            let matters = match &*outcome {
                Outcome::Crashed(_) => !matches!(inner.trouble.as_deref(), Some(Outcome::Crashed(_))),
                // An error after cancelling is only a consequence of that.
                Outcome::Failed(..) | Outcome::Kept(true) => self.scope.is_strict && inner.trouble.is_none() && !self.token.is_cancelled(),
                Outcome::Done(_) | Outcome::Kept(false) | Outcome::Cancelled => false,
            };
            if matters {
                _old = inner.trouble.replace(outcome.clone());
                self.scope.token.cancelled.store(true, Ordering::Release);
            }
            *(if self.is_local { &mut inner.local } else { &mut inner.open }) -= 1;
            *locked(&self.outcome) = Some(outcome);
            matters
        };
        if !self.is_local {
            state.running -= 1;
            self.scope.hub.start_more(&mut state);
        }
        self.scope.hub.change(&mut state);
        matters
    }

    pub fn cancel(&self) {
        self.scope.hub.update(|| self.token.cancelled.store(true, Ordering::Release));
    }

    /// How it ended, if it has.
    pub fn outcome(&self) -> Option<Arc<Outcome<'a>>> {
        locked(&self.outcome).clone()
    }
}

/// A value that tasks change one after the other. It is replaced as a whole, so everyone can read it at any time.
pub(crate) struct Lock<'a> {
    hub: Arc<Hub>,
    inner: Mutex<Held<'a>>,
}

struct Held<'a> {
    value: Arc<Parcel<'a>>,
    /// Stands for the code that is changing it.
    holder: Option<Arc<Token>>,
}

impl<'a> Lock<'a> {
    pub fn new(hub: Arc<Hub>, value: Parcel<'a>) -> Arc<Self> {
        Arc::new(Lock { hub, inner: Mutex::new(Held { value: Arc::new(value), holder: None }) })
    }
    pub fn value(&self) -> Arc<Parcel<'a>> {
        locked(&self.inner).value.clone()
    }
    /// Whether the code with this token is part of what is changing the value, so that waiting for it would never end.
    pub fn is_held_around(&self, token: &Token) -> bool {
        locked(&self.inner).holder.as_ref().is_some_and(|h| token.is_inside(h))
    }
    /// Lets only the holder of this token change the value, if nobody else is. Only for use in `Hub::look`.
    pub fn take(&self, token: &Arc<Token>) -> Option<()> {
        let mut held = locked(&self.inner);
        held.holder.is_none().then(|| held.holder = Some(token.clone()))
    }
    /// Ends that, with a new value if there is one.
    pub fn release(&self, value: Option<Parcel<'a>>) {
        // The old value is dropped after the locks are gone, because it may hold the ends of a channel.
        let _old = self.hub.update(|| {
            let mut held = locked(&self.inner);
            held.holder = None;
            value.map(|value| std::mem::replace(&mut held.value, Arc::new(value)))
        });
    }
}

/// Carries values between tasks, in order.
pub(crate) struct Channel<'a> {
    hub: Arc<Hub>,
    capacity: usize,
    inner: Mutex<Line<'a>>,
}

struct Line<'a> {
    waiting: VecDeque<Parcel<'a>>,
    closed: bool,
    has_senders: bool,
    has_receivers: bool,
}

/// All copies of a sender are one of these. The channel ends once they are gone.
pub(crate) struct SenderEnd<'a>(Arc<Channel<'a>>);
pub(crate) enum ReceiverEnd<'a> {
    Channel(ChannelEnd<'a>),
    /// Leaves out some of what another one gives.
    Filtered(Arc<ReceiverEnd<'a>>, Filter),
}

/// Ends the channel for its senders once it is gone.
pub(crate) struct ChannelEnd<'a>(Arc<Channel<'a>>);

/// Times are in microseconds.
pub(crate) enum Filter {
    /// Only values that nothing follows for this long.
    Debounce(i64),
    /// Nothing for this long after a value, and when that is over.
    Throttle(i64, Mutex<Option<Instant>>),
}

pub(crate) fn channel<'a>(hub: Arc<Hub>, capacity: usize) -> (Arc<SenderEnd<'a>>, Arc<ReceiverEnd<'a>>) {
    let line = Line { waiting: VecDeque::new(), closed: false, has_senders: true, has_receivers: true };
    let channel = Arc::new(Channel { hub, capacity, inner: Mutex::new(line) });
    (Arc::new(SenderEnd(channel.clone())), Arc::new(ReceiverEnd::Channel(ChannelEnd(channel))))
}

impl<'a> SenderEnd<'a> {
    /// Sends the value if there is room. Gives `false` if the channel is closed. The value stays with the caller if nobody
    /// can receive it any more. Only for use in `Hub::look`, like `receive`.
    pub fn send(&self, parcel: &mut Option<Parcel<'a>>) -> Option<bool> {
        let mut line = locked(&self.0.inner);
        if line.closed {
            return Some(false);
        }
        if line.has_receivers {
            if line.waiting.len() >= self.0.capacity {
                return None;
            }
            line.waiting.extend(parcel.take());
        }
        Some(true)
    }
    pub fn has_receivers(&self) -> bool {
        locked(&self.0.inner).has_receivers
    }
    /// Whether a sender has to wait.
    pub fn is_full(&self) -> bool {
        let line = locked(&self.0.inner);
        line.has_receivers && line.waiting.len() >= self.0.capacity
    }
    pub fn close(&self) {
        self.0.hub.update(|| locked(&self.0.inner).closed = true);
    }
}

impl<'a> ReceiverEnd<'a> {
    pub fn filtered(source: Arc<ReceiverEnd<'a>>, filter: Filter) -> Self {
        ReceiverEnd::Filtered(source, filter)
    }
    /// What it leaves values out of, if it does. `Machine::next_parcel` does that.
    pub fn source(&self) -> Option<(&ReceiverEnd<'a>, &Filter)> {
        if let ReceiverEnd::Filtered(source, filter) = self { Some((source, filter)) } else { None }
    }
    /// Takes the next value, if there is one. Gives `Some(None)` if there will be no more.
    pub fn receive(&self) -> Option<Option<Parcel<'a>>> {
        let end = match self {
            ReceiverEnd::Channel(end) => end,
            ReceiverEnd::Filtered(source, _) => return source.receive(),
        };
        let mut line = locked(&end.0.inner);
        let next = line.waiting.pop_front();
        if next.is_none() && !line.closed && line.has_senders { None } else { Some(next) }
    }
}

impl Drop for SenderEnd<'_> {
    fn drop(&mut self) {
        self.0.hub.update(|| locked(&self.0.inner).has_senders = false);
    }
}

impl Drop for ChannelEnd<'_> {
    fn drop(&mut self) {
        // What is left is dropped after the lock is gone, because it may hold other ends.
        let _left = self.0.hub.update(|| {
            let mut line = locked(&self.0.inner);
            line.has_receivers = false;
            std::mem::take(&mut line.waiting)
        });
    }
}
