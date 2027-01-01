//! Scopes, tasks, channels and shared values of compiled programs.
//!
//! A parallel task has a thread, and gets copies of what it uses. Everything that the runtime remembers, it remembers for each
//! thread. Tasks that take turns have a stack each. The rules are those of `src/run/turns.rs` and `src/run/parallel.rs`.
//!
//! A cancelled task leaves its code as if with an error, `invar_cancelled`, which no `catch` gets. Compiled code looks for that
//! in every loop and function, first with only a glance at `invar_cancels`.

use super::collections::Type;
use super::entities;
use super::hub::{self, Halt, Hub, Token, invar_cancels};
use super::parcels::{Parcel, Room};
use super::stacks::{Stack, change};
use super::{HANDLE, Kind, MAX_STACK, Object, TASK_STACK, Text, crash_now, invar_drop_object, invar_keep, invar_make_object, make, read, stop};
use std::cell::UnsafeCell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_TASK_STACK: usize = 40 * 1024 * 1024;
/// How long a task may go on when it never has to wait, such as while a channel is always full.
const TURN: Duration = Duration::from_millis(8);
/// The most values that can wait in a channel.
const MAX_CAPACITY: i64 = 1_000_000;
/// How many stacks wait for new tasks.
const SPARE: usize = 8;

/// The message of a crash. Without one, every task of a scope waited for another.
pub(super) struct Broken(Option<String>);
impl hub::Crash for Broken {
    fn broken() -> Self {
        Broken(Some("error: a task ended in a way that it never should; this is a bug in Invar".into()))
    }
    fn stuck() -> Self {
        Broken(None)
    }
}

/// What the program says if nothing catches the error of a task.
#[derive(Clone, Copy)]
pub(super) struct Start(*const Text);
// It is part of the program.
#[cfg(any(feature = "window", feature = "remote"))]
impl Start {
    pub(super) fn new(problem: *const Text) -> Start {
        Start(problem)
    }
}
unsafe impl Send for Start {}
unsafe impl Sync for Start {}

type Outcome = hub::Outcome<Parcel, Start, Broken>;
pub(super) type Scope = hub::Scope<Parcel, Start, Broken>;
type Task = hub::Task<Parcel, Start, Broken>;
type Lock = hub::Lock<Parcel>;

/// Calls a closure and puts its result in a place. Returns its error.
pub type Runner = unsafe extern "C" fn(*mut Object, *mut u8) -> *mut Object;

// Each program defines these, because Rust cannot share something that each thread has with other languages.
unsafe extern "C" {
    fn invar_stack_end_place() -> *mut usize;
    fn invar_seen_place() -> *mut u64;
    fn invar_drop_constants();
}

// ---------------------------------------------------------------- Handles

/// A value that stands for something that tasks share.
#[repr(C)]
struct Handle {
    object: Object,
    what: What,
}

enum What {
    Cancelled,
    Scope(Arc<Scope>),
    Task(Arc<Task>, UnsafeCell<Kept>),
    Sender(Arc<hub::SenderEnd<Parcel>>),
    Receiver(Arc<hub::ReceiverEnd<Parcel>>),
    Mutex(Arc<Lock>),
    Atomic(Arc<AtomicI64>),
}

/// What a task on the same thread has given.
struct Kept {
    ty: Option<&'static Type>,
    value: Option<Room>,
    error: *mut Object,
}
impl Drop for Kept {
    fn drop(&mut self) {
        if let (Some(ty), Some(value)) = (self.ty, &self.value) {
            unsafe { ty.drop(value.as_ptr().cast()) };
        }
        unsafe { invar_drop_object(self.error) };
    }
}

unsafe impl Sync for Kind {}
pub(super) static HANDLE_KIND: Kind = Kind {
    drop_fields: drop_handle,
    keep_fields: None,
    show: show_handle,
    equal: same_handle,
    hash: hash_handle,
    size: size_of::<Handle>(),
    id: HANDLE,
    first: null(),
    second: null(),
    entity: null(),
    links: null(),
    link_count: 0,
    drop_contents: None,
    start: 0,
    message: 0,
    text_count: 0,
};
unsafe extern "C" fn drop_handle(handle: *mut Object) {
    unsafe { (&raw mut (*handle.cast::<Handle>()).what).drop_in_place() };
}
unsafe extern "C" fn show_handle(_: *const Object) -> *mut Text {
    make(&["a task or something that tasks share"])
}
unsafe extern "C" fn same_handle(a: *const Object, b: *const Object) -> bool {
    a == b
}
unsafe extern "C" fn hash_handle(handle: *const Object) -> u64 {
    handle as u64
}

/// The error of a cancelled task.
#[unsafe(no_mangle)]
pub static invar_cancelled: Fixed = Fixed(Handle { object: Object { counter: -1, kind: &HANDLE_KIND }, what: What::Cancelled });
#[repr(transparent)]
pub struct Fixed(Handle);
unsafe impl Sync for Fixed {}

fn cancelled() -> *mut Object {
    (&raw const invar_cancelled).cast_mut().cast()
}

fn handle(what: What) -> *mut Object {
    let object = invar_make_object(&HANDLE_KIND);
    unsafe { (&raw mut (*object.cast::<Handle>()).what).write(what) };
    object
}
unsafe fn what<'h>(object: *const Object) -> &'h What {
    unsafe { &(*object.cast::<Handle>()).what }
}

/// As `copy_object` in `parcels.rs`: another end of the same channel, or the same shared value.
pub(super) unsafe fn copy_handle(old: *const Object) -> *mut Object {
    handle(match unsafe { what(old) } {
        What::Sender(end) => What::Sender(end.clone()),
        What::Receiver(end) => What::Receiver(end.clone()),
        What::Mutex(lock) => What::Mutex(lock.clone()),
        What::Atomic(number) => What::Atomic(number.clone()),
        What::Cancelled | What::Scope(_) | What::Task(..) => panic!("a task or scope went to another task; this is a bug in Invar"),
    })
}
/// The objects in the result of a task, for the search for circles.
pub(super) unsafe fn held_by_handle(handle: *const Object, work: &mut dyn FnMut(*const Object)) {
    if let What::Task(_, kept) = unsafe { what(handle) } {
        let kept = unsafe { &*kept.get() };
        work(kept.error);
        if let (Some(ty), Some(value)) = (kept.ty, &kept.value)
            && ty.holds_objects()
        {
            work(unsafe { *value.as_ptr().cast::<*const Object>() });
        }
    }
}

// ---------------------------------------------------------------- Threads

/// What belongs to the code that is running. It is swapped when another task gets its turn.
struct Context {
    token: Arc<Token>,
    /// It may not be cancelled now, because it cleans up or must come to an end.
    is_cleaning: bool,
    stack_end: usize,
    /// Scopes that are open, and the token around each.
    scopes: Vec<(Arc<Scope>, Arc<Token>)>,
    /// The tokens around the changes of shared values that are going on.
    changes: Vec<Arc<Token>>,
    /// The task that runs, except for the program's first code.
    task: Option<Arc<Task>>,
}

struct Routine {
    stack: Option<Stack>,
    /// Where to go on with this task, and where with the code that gave it its turn.
    here: usize,
    back: usize,
    context: Context,
    has_ended: bool,
    /// What to run: a closure, its runner, its task's handle and the scope that this belongs to.
    function: *mut Object,
    runner: Runner,
    handle: *mut Object,
    scope: Arc<Scope>,
    start: Start,
}

struct State {
    context: Context,
    is_task: bool,
    /// `None` for the one that runs.
    routines: Vec<Option<Box<Routine>>>,
    /// Null on the thread's first stack.
    current: *mut Routine,
    spare: Vec<Stack>,
    /// Grows whenever a task got something done.
    done: u64,
    since: Instant,
    /// What the tasks wait for, as far as this round has shown.
    waits_outside: bool,
    alarm: Option<Instant>,
    /// Errors that end a scope: which one, the error, and where its task was started.
    errors: Vec<(*const Scope, *mut Object, Start)>,
}

thread_local! {
    static STATE: UnsafeCell<Option<Box<State>>> = const { UnsafeCell::new(None) };
}

pub(super) fn hub() -> &'static Arc<Hub> {
    static SHARED: OnceLock<Arc<Hub>> = OnceLock::new();
    SHARED.get_or_init(Hub::new)
}

/// Nobody may hold this while another task can get its turn.
#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    STATE.with(|s| unsafe { (*s.get()).as_mut().expect("the program runs") })
}

/// Prepares this thread for the program's code.
pub(super) fn begin_thread(token: Arc<Token>, task: Option<Arc<Task>>) {
    let here = 0u8;
    let max = if task.is_some() { MAX_TASK_STACK } else { MAX_STACK };
    let stack_end = (&raw const here as usize).saturating_sub(max);
    let is_task = task.is_some();
    let context = Context { token, is_cleaning: false, stack_end, scopes: Vec::new(), changes: Vec::new(), task };
    let new = State {
        context,
        is_task,
        routines: Vec::new(),
        current: null_mut(),
        spare: Vec::new(),
        done: 0,
        since: Instant::now(),
        waits_outside: false,
        alarm: None,
        errors: Vec::new(),
    };
    STATE.with(|s| unsafe { *s.get() = Some(Box::new(new)) });
    unsafe { *invar_stack_end_place() = stack_end };
    look_closely();
}

pub(super) fn begin_program() {
    begin_thread(Token::new(None), None);
}

/// Frees the values that are left at the end of a task.
fn free_values() {
    unsafe { invar_drop_constants() };
    super::circles::invar_free_circles();
}

/// Frees what the runtime remembers for this thread.
pub(super) fn end_thread() {
    super::circles::end_thread();
    entities::end_thread();
    STATE.with(|s| unsafe { *s.get() = None });
}

/// The next glance at `invar_cancels` leads to `invar_go_on`.
fn look_closely() {
    unsafe { *invar_seen_place() = u64::MAX };
}

fn set_token(token: Arc<Token>) -> Arc<Token> {
    look_closely();
    std::mem::replace(&mut state().context.token, token)
}

/// Whether the code that asks has to leave, because its task was cancelled. An action happens completely or not at all, and it
/// never waits, so it is left to finish.
#[unsafe(no_mangle)]
pub extern "C" fn invar_go_on() -> bool {
    let count = invar_cancels.load(Ordering::Acquire);
    let context = &state().context;
    if context.is_cleaning || entities::is_acting() {
        return false;
    }
    if context.token.is_cancelled() {
        return true;
    }
    unsafe { *invar_seen_place() = count };
    false
}

/// Returns what it was before.
#[unsafe(no_mangle)]
pub extern "C" fn invar_cleaning(is_cleaning: bool) -> bool {
    look_closely();
    std::mem::replace(&mut state().context.is_cleaning, is_cleaning)
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_is_task() -> bool {
    state().is_task
}

// ---------------------------------------------------------------- Turns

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

/// Waits until `ready` gives something, while other tasks run. `ready` must not drop what came through a channel.
pub(super) fn wait<T>(wait: Wait, mut ready: impl FnMut() -> Option<T>) -> Result<T, Halt> {
    let hub = hub();
    let is_first = state().current.is_null();
    let can_cancel = matches!(wait, Wait::Tasks | Wait::User);
    loop {
        // First of all, so that a cancelled task takes nothing more. In `defer` it still may.
        if can_cancel && !state().context.is_cleaning && state().context.token.is_cancelled() {
            return Err(Halt::Cancelled);
        }
        let seen = hub.changes();
        if is_first {
            (state().waits_outside, state().alarm) = (false, None);
        }
        if let Some(value) = hub.look(&mut ready) {
            state().done += 1;
            if state().since.elapsed() > TURN {
                if is_first { round() } else { pause() }
                state().since = Instant::now();
            }
            return Ok(value);
        }
        if can_cancel && state().context.token.is_cancelled() {
            return Err(Halt::Cancelled);
        }
        state().waits_outside |= matches!(wait, Wait::User | Wait::Outside);
        if !is_first {
            pause();
            continue;
        }
        let done = state().done;
        round();
        if state().done == done && hub.sleep(seen, state().waits_outside, state().alarm, !state().is_task) {
            return Err(Halt::Stuck);
        }
    }
}

#[cfg(any(feature = "window", feature = "remote"))]
pub(super) fn done() -> u64 {
    state().done
}
/// Makes sure that whoever waits now looks again at this time.
#[cfg(any(feature = "window", feature = "remote"))]
pub(super) fn look_again_at(time: Instant) {
    let s = state();
    s.alarm = Some(s.alarm.map_or(time, |t| t.min(time)));
}

/// Does something that may take long, but does not use values of the program. Other tasks run meanwhile.
pub(super) fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    if state().current.is_null() && state().routines.is_empty() {
        return work();
    }
    let work = Arc::new(Mutex::new(Some(work)));
    let result = Arc::new(Mutex::new(None));
    let (theirs, slot) = (work.clone(), result.clone());
    let take = |work: &Mutex<Option<_>>| work.lock().unwrap_or_else(|e| e.into_inner()).take();
    let thread = std::thread::Builder::new().spawn(move || {
        let done = theirs.lock().unwrap_or_else(|e| e.into_inner()).take().map(|work| work());
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = done;
        hub().poke();
    });
    if thread.is_err() {
        // There are too many threads, so it has to happen here.
        return take(&work).expect("no thread took it")();
    }
    loop {
        if let Ok(value) = wait(Wait::Outside, || result.lock().unwrap_or_else(|e| e.into_inner()).take()) {
            return value;
        }
    }
}

/// Gives the turn away.
fn pause() {
    let routine = state().current;
    unsafe { change(&raw mut (*routine).here, (*routine).back) };
}

/// Gives every task a turn.
fn round() {
    let mut next = 0;
    // Tasks can start more tasks, which come last.
    while next < state().routines.len() {
        if let Some(mut routine) = state().routines[next].take() {
            let s = state();
            s.since = Instant::now();
            swap(&mut routine.context);
            let this: *mut Routine = &mut *routine;
            s.current = this;
            unsafe { change(&raw mut (*this).back, (*this).here) };
            let s = state();
            s.current = null_mut();
            swap(&mut routine.context);
            if routine.has_ended {
                if let Some(stack) = routine.stack.take()
                    && s.spare.len() < SPARE
                {
                    s.spare.push(stack);
                }
            } else {
                s.routines[next] = Some(routine);
            }
        }
        next += 1;
    }
    state().routines.retain(Option::is_some);
}

fn swap(other: &mut Context) {
    std::mem::swap(&mut state().context, other);
    unsafe { *invar_stack_end_place() = state().context.stack_end };
    look_closely();
}

/// The first code on the stack of a task.
extern "C" fn run_routine() -> ! {
    // Nothing may be left to drop here, because this never returns.
    {
        let routine = unsafe { &mut *state().current };
        let What::Task(task, kept) = (unsafe { what(routine.handle) }) else { unreachable!() };
        let mut value: Room = [0; 8];
        let error = if invar_go_on() { cancelled() } else { unsafe { (routine.runner)(routine.function, value.as_mut_ptr().cast()) } };
        unsafe { invar_drop_object(routine.function) };
        state().done += 1;
        let kept = unsafe { &mut *kept.get() };
        if error.is_null() {
            kept.value = Some(value);
            task.finish(Outcome::Kept(false));
        } else if error == cancelled() {
            task.finish(Outcome::Cancelled);
        } else {
            kept.error = error;
            #[cfg(any(feature = "window", feature = "remote"))]
            if super::windows::is_window_scope(&routine.scope) && !task.token.is_cancelled() {
                super::windows::report(error);
            }
            if task.finish(Outcome::Kept(true)) {
                unsafe { invar_keep(error.cast()) };
                state().errors.push((Arc::as_ptr(&routine.scope), error, routine.start));
            }
        }
        unsafe { invar_drop_object(routine.handle) };
        routine.context.task = None;
        state().context.task = None;
    }
    leave_routine()
}

fn leave_routine() -> ! {
    unsafe { (*state().current).has_ended = true };
    pause();
    unreachable!()
}

/// Starts a task that takes turns with this code. It gets its first turn when this code waits. Takes the function over.
pub(super) unsafe fn start_local(scope: &Arc<Scope>, function: *mut Object, runner: Runner, ty: Option<&'static Type>, start: Start) -> Option<*mut Object> {
    let Some(task) = scope.start_local() else {
        unsafe { invar_drop_object(function) };
        return None;
    };
    let stack = state().spare.pop().map_or_else(|| Stack::new(TASK_STACK), Ok);
    let stack = stack.unwrap_or_else(|error| crash_now(&format!("error: cannot start a task: {error}")));
    let context = Context {
        token: task.token.clone(),
        is_cleaning: false,
        stack_end: stack.top() - MAX_TASK_STACK,
        scopes: Vec::new(),
        changes: Vec::new(),
        task: Some(task.clone()),
    };
    let handle = handle(What::Task(task, UnsafeCell::new(Kept { ty, value: None, error: null_mut() })));
    unsafe { invar_keep(handle.cast()) };
    let here = stack.prepare(run_routine);
    let routine = Routine { stack: Some(stack), here, back: 0, context, has_ended: false, function, runner, handle, scope: scope.clone(), start };
    state().routines.push(Some(Box::new(routine)));
    Some(handle)
}

// ---------------------------------------------------------------- Crashes

/// Ends whatever the running code is part of because of a bug in the program: its task, and then every scope around that, up to
/// the program itself. Other tasks clean up first.
pub(super) fn crash(message: &str) -> ! {
    let is_inside = {
        let context = &state().context;
        context.task.is_some() || !context.scopes.is_empty()
    };
    if is_inside {
        entities::leave_everything();
    }
    while let Some((scope, outer)) = state().context.scopes.pop() {
        scope.cancel();
        set_token(outer);
        finish_scope(&scope);
    }
    let Some(task) = state().context.task.take() else { crash_now(message) };
    let broken = Outcome::Crashed(Broken(Some(message.into())));
    if state().current.is_null() {
        // What it has done still counts.
        super::stores::finish(None);
        task.finish(broken);
        drop(task);
        loop {
            std::thread::park();
        }
    }
    state().done += 1;
    task.finish(broken);
    drop(task);
    leave_routine()
}

fn stop_at(message: *const Text) -> ! {
    stop(unsafe { read(message) })
}

/// Gives the error for a task that was cancelled while it waited, or ends the program if it would wait forever.
fn halted(halt: Halt, stuck: *const Text) -> *mut Object {
    match halt {
        Halt::Cancelled => cancelled(),
        Halt::Stuck => stop_at(stuck),
    }
}

// ---------------------------------------------------------------- Scopes

/// Waits for every task of a scope. Gives what went wrong, if anything did.
fn finish_scope(scope: &Arc<Scope>) -> Option<Arc<Outcome>> {
    loop {
        match wait(Wait::End, || scope.end()) {
            Ok(trouble) => return trouble,
            Err(_) => scope.give_up(),
        }
    }
}

/// Opens a scope around the code that follows.
#[cfg_attr(not(any(feature = "window", feature = "remote")), allow(dead_code))]
pub(super) fn open_scope(is_strict: bool) -> Arc<Scope> {
    let scope = Scope::new(hub().clone(), state().context.token.clone(), is_strict);
    let outer = set_token(scope.token.clone());
    state().context.scopes.push((scope.clone(), outer));
    scope
}
/// Ends the newest one. Gives the message if something in it has crashed.
#[cfg(any(feature = "window", feature = "remote"))]
pub(super) fn close_scope(scope: &Arc<Scope>, stuck: &str) -> Option<String> {
    if let Some((_, outer)) = state().context.scopes.pop() {
        set_token(outer);
    }
    match finish_scope(scope).as_deref() {
        Some(Outcome::Crashed(Broken(message))) => Some(message.clone().unwrap_or_else(|| stuck.into())),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_scope_begin() -> *mut Object {
    handle(What::Scope(open_scope(true)))
}

/// Ends the newest scope. `is_early` says that the code left it before its end, so nobody needs its tasks. Gives the error with
/// which to leave the code around the scope, or null. `problem` gets what to say if nothing catches it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_scope_end(scope: *mut Object, is_early: bool, stuck: *const Text, problem: *mut *const Text) -> *mut Object {
    let What::Scope(scope) = (unsafe { what(scope) }) else { unreachable!() };
    if let Some((_, outer)) = state().context.scopes.pop() {
        set_token(outer);
    }
    if is_early {
        scope.cancel();
    }
    let trouble = finish_scope(scope);
    let found = state().errors.iter().position(|(s, ..)| *s == Arc::as_ptr(scope));
    let kept = found.map(|i| state().errors.remove(i));
    let leave = |error: *mut Object, start: Start| {
        unsafe { *problem = start.0 };
        error
    };
    if let Some(Outcome::Crashed(Broken(message))) = trouble.as_deref() {
        stop(message.as_deref().unwrap_or_else(|| unsafe { read(stuck) }));
    }
    if !state().context.is_cleaning && state().context.token.is_cancelled() {
        if let Some((_, error, _)) = kept {
            unsafe { invar_drop_object(error) };
        }
        return cancelled();
    }
    match (trouble.as_deref(), kept) {
        (Some(Outcome::Failed(error, start)), _) => leave(unsafe { error.unpack_object() }, *start),
        (_, Some((_, error, start))) => leave(error, start),
        _ => null_mut(),
    }
}

/// `s.start(function)`. `problem` is what to say if nothing catches its error, and `ended` if the scope has ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_start_task(scope: *const Object, function: *mut Object, runner: Runner, ty: Option<&'static Type>, problem: *const Text, ended: *const Text) -> *mut Object {
    let What::Scope(scope) = (unsafe { what(scope) }) else { unreachable!() };
    unsafe { start_local(scope, function, runner, ty, Start(problem)) }.unwrap_or_else(|| stop_at(ended))
}

/// `s.spawn(function)`, in the same way. The result is null if the task gives nothing, and `ty` too.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_spawn(scope: *const Object, function: *mut Object, runner: Runner, ty: Option<&'static Type>, problem: *const Text, ended: *const Text) -> *mut Object {
    let What::Scope(scope) = (unsafe { what(scope) }) else { unreachable!() };
    let (work, start) = (unsafe { Parcel::pack_object(function) }, Start(problem));
    unsafe { invar_drop_object(function) };
    let run = move |task: &Arc<Task>| {
        let start = start;
        begin_thread(task.token.clone(), Some(task.clone()));
        let (mut value, function): (Room, _) = ([0; 8], unsafe { work.take_object() });
        let place = value.as_mut_ptr().cast::<u8>();
        let error = if invar_go_on() { cancelled() } else { unsafe { runner(function, place) } };
        let outcome = unsafe {
            if error == cancelled() {
                Outcome::Cancelled
            } else if error.is_null() {
                let parcel = Parcel::pack(place, ty);
                if let Some(ty) = ty {
                    ty.drop(place);
                }
                Outcome::Done(parcel)
            } else {
                let parcel = Parcel::pack_object(error);
                invar_drop_object(error);
                Outcome::Failed(parcel, start)
            }
        };
        unsafe { invar_drop_object(function) };
        // Saves the stores that the task opened.
        let problem = super::stores::finish(None);
        free_values();
        end_thread();
        problem.map_or(outcome, |problem| Outcome::Crashed(Broken(Some(problem))))
    };
    // SAFETY: nothing in it refers to this thread.
    match unsafe { scope.start(run) } {
        Some(task) => handle(What::Task(task, UnsafeCell::new(Kept { ty, value: None, error: null_mut() }))),
        None => stop_at(ended),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_task_cancel(task: *const Object) {
    if let What::Task(task, _) = unsafe { what(task) } {
        task.cancel();
    }
}

#[cfg(any(feature = "window", feature = "remote"))]
pub(super) unsafe fn has_ended(task: *const Object) -> bool {
    matches!(unsafe { what(task) }, What::Task(task, _) if task.outcome().is_some())
}

/// Waits for a task and puts its result in `out`. Returns its error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_task_join(task: *const Object, out: *mut u8, stuck: *const Text, was_cancelled: *const Text) -> *mut Object {
    let What::Task(task, kept) = (unsafe { what(task) }) else { unreachable!() };
    let outcome = match wait(Wait::Tasks, || task.outcome()) {
        Ok(outcome) => outcome,
        Err(halt) => return halted(halt, stuck),
    };
    let kept = unsafe { &*kept.get() };
    unsafe {
        match &*outcome {
            Outcome::Done(value) => value.unpack(out),
            Outcome::Failed(error, _) => return error.unpack_object(),
            Outcome::Kept(true) => {
                invar_keep(kept.error.cast());
                return kept.error;
            }
            Outcome::Kept(false) => {
                if let (Some(ty), Some(value)) = (kept.ty, &kept.value) {
                    ty.keep(value.as_ptr().cast());
                    out.copy_from_nonoverlapping(value.as_ptr().cast(), ty.size());
                }
            }
            Outcome::Cancelled => stop_at(was_cancelled),
            Outcome::Crashed(Broken(message)) => stop(message.as_deref().unwrap_or(hub::STUCK)),
        }
    }
    null_mut()
}

// ---------------------------------------------------------------- Channels

/// Puts the two ends in `out`. `problem` has `\u{1}` where the capacity goes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_channel(capacity: i64, problem: *const Text, out: *mut [*mut Object; 2]) {
    if !(1..=MAX_CAPACITY).contains(&capacity) {
        stop(&unsafe { read(problem) }.replacen('\u{1}', &capacity.to_string(), 1));
    }
    let (sender, receiver) = hub::channel(hub().clone(), capacity as usize);
    unsafe { *out = [handle(What::Sender(sender)), handle(What::Receiver(receiver))] };
}

/// Takes the value over. Returns the error for a cancelled task, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_send(end: *const Object, value: *const u8, ty: &'static Type, closed: *const Text, stuck: *const Text) -> *mut Object {
    let What::Sender(end) = (unsafe { what(end) }) else { unreachable!() };
    let mut parcel = Some(unsafe { Parcel::pack(value, Some(ty)) });
    unsafe { ty.drop(value) };
    match wait(Wait::Tasks, || end.send(&mut parcel)) {
        Ok(true) => null_mut(),
        Ok(false) => stop_at(closed),
        Err(halt) => halted(halt, stuck),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_close(end: *const Object) {
    if let What::Sender(end) = unsafe { what(end) } {
        end.close();
    }
}
/// Puts the next value in `out`. Gives 0, 1 if there will be no more, or 2 if the task was cancelled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_receive(end: *const Object, out: *mut u8, stuck: *const Text) -> i32 {
    let What::Receiver(end) = (unsafe { what(end) }) else { unreachable!() };
    match wait(Wait::Tasks, || end.receive()) {
        Ok(Some(parcel)) => {
            unsafe { parcel.take(out) };
            0
        }
        Ok(None) => 1,
        Err(halt) => {
            halted(halt, stuck);
            2
        }
    }
}

// ---------------------------------------------------------------- Shared values

/// Takes the value over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_make_mutex(value: *const u8, ty: &'static Type) -> *mut Object {
    unsafe {
        let parcel = Parcel::pack(value, Some(ty));
        ty.drop(value);
        handle(What::Mutex(hub::Lock::new(hub().clone(), parcel)))
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_mutex_get(lock: *const Object, out: *mut u8) {
    if let What::Mutex(lock) = unsafe { what(lock) } {
        unsafe { lock.value().unpack(out) };
    }
}
/// Lets only the code that follows change the value, until `invar_mutex_put` or `invar_mutex_abandon`. Returns the error for a
/// cancelled task, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_mutex_take(lock: *const Object, itself: *const Text, stuck: *const Text) -> *mut Object {
    let What::Mutex(lock) = (unsafe { what(lock) }) else { unreachable!() };
    if lock.is_held_around(&state().context.token) {
        stop_at(itself);
    }
    // Everything that the change does, also in tasks that it starts, is known by this token.
    let own = Token::new(Some(state().context.token.clone()));
    if let Err(halt) = wait(Wait::Tasks, || lock.take(&own)) {
        return halted(halt, stuck);
    }
    let outer = set_token(own);
    state().context.changes.push(outer);
    null_mut()
}
unsafe fn end_change(lock: *const Object, value: Option<Parcel>) {
    let What::Mutex(lock) = (unsafe { what(lock) }) else { unreachable!() };
    if let Some(outer) = state().context.changes.pop() {
        set_token(outer);
    }
    lock.release(value);
}
/// Takes the value over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_mutex_put(lock: *const Object, value: *const u8, ty: &'static Type) {
    unsafe {
        let parcel = Parcel::pack(value, Some(ty));
        ty.drop(value);
        end_change(lock, Some(parcel));
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_mutex_abandon(lock: *const Object) {
    unsafe { end_change(lock, None) };
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_make_atomic(n: i64) -> *mut Object {
    handle(What::Atomic(Arc::new(AtomicI64::new(n))))
}
unsafe fn atomic<'h>(number: *const Object) -> &'h AtomicI64 {
    match unsafe { what(number) } {
        What::Atomic(number) => number,
        _ => unreachable!(),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_atomic_get(number: *const Object) -> i64 {
    unsafe { atomic(number) }.load(Ordering::SeqCst)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_atomic_set(number: *const Object, n: i64) {
    unsafe { atomic(number) }.store(n, Ordering::SeqCst);
}
/// Puts the new number in `out`. Gives `false` if it would be too large.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_atomic_add(number: *const Object, n: i64, out: *mut i64) -> bool {
    let number = unsafe { atomic(number) };
    let mut old = number.load(Ordering::SeqCst);
    loop {
        let Some(new) = old.checked_add(n) else { return false };
        match number.compare_exchange_weak(old, new, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => {
                unsafe { *out = new };
                return true;
            }
            Err(now) => old = now,
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_atomic_replace(number: *const Object, old: i64, new: i64) -> bool {
    unsafe { atomic(number) }.compare_exchange(old, new, Ordering::SeqCst, Ordering::SeqCst).is_ok()
}

// ---------------------------------------------------------------- Files

/// Whether the running task should stop, for work that it has given to another thread.
pub(super) fn token() -> Arc<Token> {
    state().context.token.clone()
}
