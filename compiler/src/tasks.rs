//! What tasks that run at the same time share: scopes, results and channels.
//!
//! A parallel task has a thread and an interpreter of its own, and can have more tasks inside it that take turns. Values cross from one to another as copies, so nothing that
//! can change is ever shared. Everything here is guarded by one lock, the hub's. A task waits until something changes
//! and then looks again whether it can go on.

use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::value::{Table, Value, parts};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

/// A value on its way to another task.
#[derive(Clone)]
pub(crate) enum Parcel {
    Void,
    None,
    Bool(bool),
    Int(i64),
    Sized(&'static str, i128),
    Float(f64),
    Decimal(Decimal),
    Date(i64),
    Str(Arc<str>),
    Bytes(Arc<[u8]>),
    Char(char),
    List(Vec<Parcel>),
    Map(Vec<(Parcel, Parcel)>),
    Set(Vec<Parcel>),
    Tuple(Vec<Parcel>),
    Entry(Box<(Parcel, Parcel)>),
    Data(usize, Vec<Parcel>),
    Enum(usize, usize, Vec<Parcel>),
    Distinct(usize, Box<Parcel>),
    Id(usize, u64),
    Sender(Arc<SenderEnd>),
    Receiver(Arc<ReceiverEnd>),
}

impl Parcel {
    /// `None` for what belongs to one task. The checker has ruled that out.
    pub fn pack(value: &Value) -> Option<Parcel> {
        let all = |items: &[Value]| items.iter().map(Parcel::pack).collect::<Option<Vec<_>>>();
        Some(match value {
            Value::Void => Parcel::Void,
            Value::None => Parcel::None,
            Value::Bool(b) => Parcel::Bool(*b),
            Value::Int(n) => Parcel::Int(*n),
            Value::Sized(name, n) => Parcel::Sized(name, *n),
            Value::Float(n) => Parcel::Float(*n),
            Value::Decimal(n) => Parcel::Decimal(*n),
            Value::Date(n) => Parcel::Date(*n),
            Value::Str(text) => Parcel::Str(Arc::from(&**text)),
            Value::Bytes(bytes) => Parcel::Bytes(Arc::from(&**bytes)),
            Value::Char(c) => Parcel::Char(*c),
            Value::List(items) => Parcel::List(all(items)?),
            Value::Map(map) => Parcel::Map(map.entries.iter().map(|(k, v)| Some((Parcel::pack(k)?, Parcel::pack(v)?))).collect::<Option<_>>()?),
            Value::Set(items) => Parcel::Set(items.keys().map(Parcel::pack).collect::<Option<_>>()?),
            Value::Tuple(items) => Parcel::Tuple(all(items)?),
            Value::Entry(entry) => Parcel::Entry(Box::new((Parcel::pack(&entry.0)?, Parcel::pack(&entry.1)?))),
            Value::Data(id, items) => Parcel::Data(*id, all(items)?),
            Value::Enum(id, variant, items) => Parcel::Enum(*id, *variant, all(items)?),
            Value::Distinct(id, inner) => Parcel::Distinct(*id, Box::new(Parcel::pack(inner)?)),
            Value::Id(ty, id) => Parcel::Id(*ty, *id),
            Value::Sender(end) => Parcel::Sender(end.clone()),
            Value::Receiver(end) => Parcel::Receiver(end.clone()),
            Value::Entity(_) | Value::Func(_) | Value::Pointer(_) | Value::Scope(_) | Value::Task(_) => return None,
        })
    }

    pub fn unpack<'a>(&self) -> Value<'a> {
        let all = |items: &[Parcel]| parts(items.iter().map(Parcel::unpack).collect());
        match self {
            Parcel::Void => Value::Void,
            Parcel::None => Value::None,
            Parcel::Bool(b) => Value::Bool(*b),
            Parcel::Int(n) => Value::Int(*n),
            Parcel::Sized(name, n) => Value::Sized(name, *n),
            Parcel::Float(n) => Value::Float(*n),
            Parcel::Decimal(n) => Value::Decimal(*n),
            Parcel::Date(n) => Value::Date(*n),
            Parcel::Str(text) => Value::text(&**text),
            Parcel::Bytes(bytes) => Value::Bytes(Rc::from(&**bytes)),
            Parcel::Char(c) => Value::Char(*c),
            Parcel::List(items) => Value::List(all(items)),
            Parcel::Map(entries) => {
                let mut map = Table::default();
                for (key, value) in entries {
                    map.set(key.unpack(), value.unpack());
                }
                Value::Map(Rc::new(map))
            }
            Parcel::Set(items) => Value::set(items.iter().map(Parcel::unpack)),
            Parcel::Tuple(items) => Value::Tuple(all(items)),
            Parcel::Entry(entry) => Value::Entry(Rc::new((entry.0.unpack(), entry.1.unpack()))),
            Parcel::Data(id, items) => Value::Data(*id, all(items)),
            Parcel::Enum(id, variant, items) => Value::Enum(*id, *variant, all(items)),
            Parcel::Distinct(id, inner) => Value::Distinct(*id, Rc::new(inner.unpack())),
            Parcel::Id(ty, id) => Value::Id(*ty, *id),
            Parcel::Sender(end) => Value::Sender(end.clone()),
            Parcel::Receiver(end) => Value::Receiver(end.clone()),
        }
    }
}

/// Says whether some work should stop. It also stops when the work around it does.
pub(crate) struct Token {
    cancelled: AtomicBool,
    outer: Option<Arc<Token>>,
}

impl Token {
    pub fn new(outer: Option<Arc<Token>>) -> Arc<Token> {
        Arc::new(Token { cancelled: AtomicBool::new(false), outer })
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.outer.as_ref().is_some_and(|t| t.is_cancelled())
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
    limit: usize,
}

/// Why waiting ended without a result.
pub(crate) enum Halt {
    Cancelled,
    /// Every task waits for another.
    Stuck,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        let limit = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
        Arc::new(Hub { state: Mutex::new(State { running: 1, ..State::default() }), changed: Condvar::new(), limit })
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
            let job = Arc::new(Mutex::new(Some(job)));
            let own = job.clone();
            let run = move || {
                let job = locked(&own).take();
                if let Some(job) = job {
                    job();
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
pub(crate) enum Outcome {
    Done(Parcel),
    /// With an error, and where it was started.
    Failed(Parcel, Span),
    /// A task on the same thread keeps its result or error there. The second value says whether it is an error.
    Kept(bool),
    Cancelled,
    /// With a bug in the program.
    Crashed(Box<Diag>),
}

/// A task that was started.
pub(crate) struct Task {
    scope: Arc<Scope>,
    /// It takes turns with the code that started it, on the same thread.
    is_local: bool,
    pub token: Arc<Token>,
    outcome: Mutex<Option<Arc<Outcome>>>,
}

/// A `scope` that is running.
pub(crate) struct Scope {
    hub: Arc<Hub>,
    /// An error in one task ends them all.
    is_strict: bool,
    pub token: Arc<Token>,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Tasks that are not done, on other threads and on the scope's own.
    open: usize,
    local: usize,
    ended: bool,
    /// The first thing that went wrong.
    trouble: Option<Arc<Outcome>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Scope {
    pub fn new(hub: Arc<Hub>, outer: Arc<Token>, is_strict: bool) -> Arc<Scope> {
        Arc::new(Scope { hub, is_strict, token: Token::new(Some(outer)), inner: Mutex::default() })
    }

    /// Starts a task, or gives `None` if the scope has ended.
    ///
    /// # Safety
    /// Whatever `work` refers to must live until `end` has given something, or `wait_for_threads` has returned.
    pub unsafe fn start<'w>(self: &Arc<Scope>, work: impl FnOnce(&Arc<Token>) -> Outcome + Send + 'w) -> Option<Arc<Task>> {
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
    pub fn start_local(self: &Arc<Scope>) -> Option<Arc<Task>> {
        let _state = self.hub.lock();
        let mut inner = locked(&self.inner);
        if inner.ended {
            return None;
        }
        inner.local += 1;
        Some(Arc::new(Task { scope: self.clone(), is_local: true, token: Token::new(Some(self.token.clone())), outcome: Mutex::new(None) }))
    }

    /// Ends the scope if every task is done, and gives what went wrong, if anything did.
    pub fn end(&self) -> Option<Option<Arc<Outcome>>> {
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

impl Task {
    /// Returns whether this is why the scope ends.
    pub fn finish(&self, outcome: Outcome) -> bool {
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
    pub fn outcome(&self) -> Option<Arc<Outcome>> {
        locked(&self.outcome).clone()
    }
}

/// Carries values between tasks, in order.
pub(crate) struct Channel {
    hub: Arc<Hub>,
    capacity: usize,
    inner: Mutex<Line>,
}

struct Line {
    waiting: VecDeque<Parcel>,
    closed: bool,
    has_senders: bool,
    has_receivers: bool,
}

/// All copies of a sender are one of these. The channel ends once they are gone.
pub(crate) struct SenderEnd(Arc<Channel>);
pub(crate) struct ReceiverEnd(Arc<Channel>);

pub(crate) fn channel(hub: Arc<Hub>, capacity: usize) -> (Arc<SenderEnd>, Arc<ReceiverEnd>) {
    let line = Line { waiting: VecDeque::new(), closed: false, has_senders: true, has_receivers: true };
    let channel = Arc::new(Channel { hub, capacity, inner: Mutex::new(line) });
    (Arc::new(SenderEnd(channel.clone())), Arc::new(ReceiverEnd(channel)))
}

impl SenderEnd {
    /// Sends the value if there is room. Gives `false` if the channel is closed. The value stays with the caller if nobody
    /// can receive it any more. Only for use in `Hub::look`, like `receive`.
    pub fn send(&self, parcel: &mut Option<Parcel>) -> Option<bool> {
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
    pub fn close(&self) {
        self.0.hub.update(|| locked(&self.0.inner).closed = true);
    }
}

impl ReceiverEnd {
    /// Takes the next value, if there is one. Gives `Some(None)` if there will be no more.
    pub fn receive(&self) -> Option<Option<Parcel>> {
        let mut line = locked(&self.0.inner);
        let next = line.waiting.pop_front();
        if next.is_none() && !line.closed && line.has_senders { None } else { Some(next) }
    }
}

impl Drop for SenderEnd {
    fn drop(&mut self) {
        self.0.hub.update(|| locked(&self.0.inner).has_senders = false);
    }
}

impl Drop for ReceiverEnd {
    fn drop(&mut self) {
        // What is left is dropped after the lock is gone, because it may hold other ends.
        let _left = self.0.hub.update(|| {
            let mut line = locked(&self.0.inner);
            line.has_receivers = false;
            std::mem::take(&mut line.waiting)
        });
    }
}
