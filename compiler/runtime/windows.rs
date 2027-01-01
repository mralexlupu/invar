//! Windows of compiled programs.
//!
//! A view is a function that describes its widgets, one after another, to this module. That works out which widget is which,
//! and remembers what each one does. The toolkit, which is the same as the interpreter's, runs on the first thread.
//!
//! Each handler is a task, so the window goes on while one waits. The rules are those of `src/run/windows.rs`.

use super::collections::Type;
use super::entities::Entity;
use super::fields::{Form, Typed, read_field};
use super::numbers::Exact;
use super::parcels::Room;
use super::hub::{Halt, STUCK};
use super::tasks::{self, Scope, Start, Wait, wait};
use super::ui::{Ask, Ends, Event, Kind as Widget, Link, Message, Node, Reply, Screen, Shortcut, connect};
use super::{Object, Text, invar_drop, invar_drop_object, invar_keep, invar_show_object, make, read, stop};
use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Views can contain themselves, so there has to be an end to it.
const MAX_DEPTH: usize = 100;
const DEFAULT_SPACING: f32 = 8.0;
const MAX_SIZE: i64 = 100_000;
/// How long the window waits for a handler, so that quick ones show their result at once.
const PATIENCE: Duration = Duration::from_millis(50);
/// How often the window changes on its own, at most.
const FRAME: Duration = Duration::from_millis(33);

const WIDGETS: [Widget; 13] = [
    Widget::Column, Widget::Row, Widget::Scroll, Widget::Spacer, Widget::Text, Widget::Heading, Widget::Button, Widget::ListItem, Widget::Checkbox,
    Widget::TextField, Widget::TextArea, Widget::NumberField, Widget::DateField,
];

/// A closure that this module holds.
struct Function(*mut Object);
impl Drop for Function {
    fn drop(&mut self) {
        unsafe { invar_drop_object(self.0) };
    }
}
impl Clone for Function {
    fn clone(&self) -> Function {
        unsafe { invar_keep(self.0.cast()) };
        Function(self.0)
    }
}
impl Function {
    fn into_object(self) -> *mut Object {
        std::mem::ManuallyDrop::new(self).0
    }
    /// The address of its code, which comes right after the start of the object.
    fn code(&self) -> *const () {
        unsafe { *self.0.add(1).cast::<*const ()>() }
    }
    /// Runs an action. Gives its error, or null.
    fn run(&self) -> *mut Object {
        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn(*mut Object) -> *mut Object>(self.code())(self.0) }
    }
}

/// What a field is bound to.
#[derive(Clone)]
struct Bound {
    /// Reads or writes the value.
    access: Function,
    /// `None` for `String` and `Bool`.
    form: Option<Form>,
    is_text: bool,
    ty: &'static Type,
}
impl Bound {
    fn access(&self, writes: bool, place: *mut u8) {
        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn(*mut Object, bool, *mut u8)>(self.access.code())(self.access.0, writes, place) };
    }
    fn read(&self) -> Room {
        let mut room = [0; 8];
        self.access(false, room.as_mut_ptr().cast());
        room
    }
    /// Takes the value over.
    fn write(&self, mut value: Room) {
        self.access(true, value.as_mut_ptr().cast());
    }
    fn is_same(&self, a: &Room, b: &Room) -> bool {
        unsafe { self.ty.same(a.as_ptr().cast(), b.as_ptr().cast()) }
    }
}

#[derive(Clone)]
enum Wire {
    Call(Function),
    /// An action, which never waits.
    Act(Function),
    Field(Bound),
}

/// What the user typed, while the bound field still holds the value it led to.
struct Draft {
    text: String,
    value: Room,
    invalid: bool,
}

/// The widgets inside one other widget, while they are being described.
struct Level {
    parent: u64,
    /// The view calls that led here.
    calls: u64,
    depth: usize,
    nodes: Vec<Node>,
    /// How often each place in the source, or each key, has made a widget here.
    seen: HashMap<u64, u64>,
}
impl Level {
    fn new(parent: u64, depth: usize) -> Self {
        Level { parent, calls: 0, depth, nodes: Vec::new(), seen: HashMap::new() }
    }
}

fn mix(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// The widget that is being described, before what is inside it.
struct Pending {
    node: Node,
    place: u64,
    key: Option<u64>,
    wire: Option<Wire>,
    enter: Option<Function>,
}

/// What the window has to deal with next.
enum Next {
    Event(Event),
    Failed(String),
    Closed,
    /// A handler or task has crashed.
    Crash,
    /// A task may have changed something.
    Draw,
}

#[derive(Default)]
struct State {
    link: Option<Link>,
    is_open: bool,
    levels: Vec<Level>,
    pending: Option<Pending>,
    /// Widgets whose insides are being described.
    open: Vec<Node>,
    /// The view calls around the current one.
    callers: Vec<u64>,
    wires: HashMap<u64, Wire>,
    /// What Enter does in a field.
    enters: HashMap<u64, Function>,
    drafts: HashMap<u64, Draft>,
    /// What the window shows on top, and what it shows after that.
    error: Option<String>,
    errors: VecDeque<String>,
    /// The handlers that run, and what `ui.start` started, while the window is open.
    scopes: Option<(Arc<Scope>, Arc<Scope>)>,
    /// What came from the other side and nobody has taken yet.
    events: VecDeque<Event>,
    failed: Option<String>,
    answer: Option<Result<Option<String>, String>>,
    /// The other side is gone.
    is_cut: bool,
    /// A dialog is open.
    is_asking: bool,
}
impl State {
    /// Sorts what has come from the other side.
    fn receive(&mut self) {
        while let Some(link) = &self.link {
            match link.from.try_recv() {
                Ok(Reply::Event(event)) => self.events.push_back(event),
                Ok(Reply::Failed(problem)) => self.failed = Some(problem),
                Ok(Reply::Answer(answer)) => self.answer = Some(answer),
                Err(error) => {
                    self.is_cut |= error == std::sync::mpsc::TryRecvError::Disconnected;
                    return;
                }
            }
        }
    }
    fn has_crashed(&self) -> bool {
        self.scopes.as_ref().is_some_and(|(handlers, tasks)| handlers.has_trouble() || tasks.has_trouble())
    }
}

// Only the program's own thread has a link.
thread_local! {
    static STATE: UnsafeCell<Option<Box<State>>> = const { UnsafeCell::new(None) };
}

#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    STATE.with(|s| unsafe { (*s.get()).get_or_insert_with(Box::default) })
}

// ---------------------------------------------------------------- Both threads

/// Runs the program on a thread of its own, and its windows on this one.
pub(super) fn start_with(run: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>, program: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let (link, ends): (Link, Ends) = connect(tasks::hub().clone());
    let thread = run(Box::new(move || {
        state().link = Some(link);
        program();
        // This ends what the other thread does.
        state().link = None;
    }))?;
    show(ends);
    let _ = thread.join();
    Ok(())
}

#[cfg(not(feature = "remote"))]
fn show(ends: Ends) {
    super::ui::serve(ends, &mut super::desktop::Desktop);
}
/// For tests: a socket, on the other side of which somebody looks at the windows.
#[cfg(feature = "remote")]
fn show(ends: Ends) {
    let path = std::env::var("INVAR_WINDOWS").expect("the path of a socket in INVAR_WINDOWS");
    let socket = std::os::unix::net::UnixStream::connect(path).expect("somebody at the socket");
    let end = || socket.try_clone().expect("another end");
    let close = || drop(socket.shutdown(std::net::Shutdown::Write));
    super::remote::relay(ends, std::io::BufReader::new(end()), end(), close);
}

fn link() -> &'static Link {
    state().link.as_ref().expect("the program runs")
}

/// Asks the user for a path, for saving if there is a name. Gives null if the user cancelled, `why` gets a problem, and
/// `has_to_stop` whether the task was cancelled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_ask_path(name: *const Text, why: *mut *mut Text, has_to_stop: *mut bool) -> *mut Text {
    unsafe { *has_to_stop = false };
    let fail = |problem: &str| {
        unsafe { *why = make(&[problem]) };
        null_mut()
    };
    if tasks::invar_is_task() {
        return fail("a parallel task cannot open a dialog");
    }
    let question = if name.is_null() { Ask::OpenPath } else { Ask::SavePath(unsafe { read(name) }.into()) };
    match wait(Wait::User, || (!std::mem::replace(&mut state().is_asking, true)).then_some(())) {
        Ok(()) => {}
        Err(Halt::Cancelled) => {
            unsafe { *has_to_stop = true };
            return null_mut();
        }
        Err(Halt::Stuck) => stop(STUCK),
    }
    state().answer = None;
    link().send(Message::Ask(question));
    let answer = wait(Wait::Outside, || {
        state().receive();
        state().answer.take().or_else(|| state().is_cut.then(|| Err("the dialog closed unexpectedly".into())))
    });
    state().is_asking = false;
    match answer {
        Ok(Ok(path)) => path.map_or(null_mut(), |path| make(&[&path])),
        Ok(Err(problem)) => fail(&problem),
        Err(_) => stop(STUCK),
    }
}

/// How a window ended.
enum End {
    Closed,
    Failed(String),
    Halted(Halt),
}

/// Shows a window until the user closes it. Gives null or what went wrong, or `invar_cancelled` if the task was cancelled.
/// `stuck` is the message for when everything waits for something else.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_run_window(title: *const Text, shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity), stuck: *const Text, has_to_stop: *mut bool) -> *mut Text {
    unsafe { *has_to_stop = false };
    if tasks::invar_is_task() {
        return make(&["a parallel task cannot open a window"]);
    }
    if std::mem::replace(&mut state().is_open, true) {
        return make(&["a window is already open"]);
    }
    let stuck = unsafe { read(stuck) };
    let handlers = tasks::open_scope(false);
    let started = tasks::open_scope(false);
    state().scopes = Some((handlers.clone(), started.clone()));
    let end = unsafe { run_window(read(title), shown, view) };
    // Handlers finish what they do, such as saving a file, unless the program itself is stopping.
    started.cancel();
    if !matches!(end, End::Closed) {
        handlers.cancel();
    }
    let crashes = [tasks::close_scope(&started, stuck), tasks::close_scope(&handlers, stuck)];
    let s = state();
    s.scopes = None;
    s.is_open = false;
    // Dropping a function can free much, but never runs the program's code.
    drop(std::mem::take(&mut s.wires));
    drop(std::mem::take(&mut s.enters));
    s.drafts.clear();
    s.events.clear();
    s.error = None;
    let unseen = std::mem::take(&mut s.errors).pop_front().map(|error| format!("after the window closed: {error}"));
    let [started, handlers] = crashes;
    if let Some(crash) = handlers.or(started) {
        stop(&crash);
    }
    match end {
        End::Closed => unseen.map_or(null_mut(), |problem| make(&[&problem])),
        End::Failed(problem) => make(&[&problem]),
        End::Halted(Halt::Stuck) => stop(stuck),
        End::Halted(Halt::Cancelled) => {
            unsafe { *has_to_stop = true };
            null_mut()
        }
    }
}

unsafe fn run_window(title: &str, shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity)) -> End {
    let mut screen = Screen { root: unsafe { draw(shown, view) }, error: None };
    link().send(Message::Open(title.into(), screen.clone()));
    let (mut drawn, mut drawn_at) = (tasks::done(), Instant::now());
    loop {
        let next = wait(Wait::User, || {
            let s = state();
            s.receive();
            if s.has_crashed() {
                return Some(Next::Crash);
            }
            if let Some(problem) = s.failed.take() {
                return Some(Next::Failed(problem));
            }
            if let Some(event) = s.events.pop_front() {
                return Some(Next::Event(event));
            }
            if s.is_cut {
                return Some(Next::Closed);
            }
            if tasks::done() != drawn || (s.error.is_none() && !s.errors.is_empty()) {
                let due = drawn_at + FRAME;
                if Instant::now() >= due {
                    return Some(Next::Draw);
                }
                tasks::look_again_at(due);
            }
            None
        });
        let is_event = match next {
            Ok(Next::Crash | Next::Closed | Next::Event(Event::Close)) => return End::Closed,
            Ok(Next::Failed(problem)) => return End::Failed(problem),
            Ok(Next::Event(event)) => {
                state().error = None;
                if let Some(task) = handle(event) {
                    wait_for_handler(task);
                }
                if state().has_crashed() {
                    return End::Closed;
                }
                true
            }
            Ok(Next::Draw) => false,
            Err(halt) => {
                close_window();
                return End::Halted(halt);
            }
        };
        if state().error.is_none() {
            state().error = state().errors.pop_front().or_else(super::stores::save_problem);
        }
        let new = Screen { root: unsafe { draw(shown, view) }, error: state().error.clone() };
        (drawn, drawn_at) = (tasks::done(), Instant::now());
        if is_event || new != screen {
            screen = new;
            link().send(Message::Show(screen.clone(), is_event));
        }
    }
}

/// Gives a handler a moment, or as long as it takes if it asks the user something. Takes the task over.
fn wait_for_handler(task: *mut Object) {
    let until = Instant::now() + PATIENCE;
    // If this is cancelled, the window finds out next.
    let _ = wait(Wait::User, || {
        let s = state();
        s.receive();
        if unsafe { tasks::has_ended(task) } || s.has_crashed() || s.is_cut {
            return Some(());
        }
        if !s.is_asking {
            if Instant::now() >= until {
                return Some(());
            }
            tasks::look_again_at(until);
        }
        None
    });
    unsafe { invar_drop_object(task) };
}

/// Closes the window for a program that goes on without it.
fn close_window() {
    link().send(Message::End);
    let _ = wait(Wait::Outside, || {
        let s = state();
        s.receive();
        let is_closed = s.events.contains(&Event::Close) || s.failed.take().is_some() || s.is_cut;
        is_closed.then_some(())
    });
}

/// Whether the tasks of this scope belong to the window, which shows their errors.
pub(super) fn is_window_scope(scope: &Arc<Scope>) -> bool {
    state().scopes.as_ref().is_some_and(|(handlers, tasks)| Arc::ptr_eq(handlers, scope) || Arc::ptr_eq(tasks, scope))
}

/// `ui.start(function)`. `closed` is the message for when no window is open. See `invar_start_task`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_ui_start(function: *mut Object, runner: tasks::Runner, ty: Option<&'static Type>, problem: *const Text, closed: *const Text) -> *mut Object {
    let scope = state().scopes.as_ref().map(|(_, tasks)| tasks.clone());
    let task = scope.and_then(|scope| unsafe { tasks::start_local(&scope, function, runner, ty, Start::new(problem)) });
    task.unwrap_or_else(|| stop(unsafe { read(closed) }))
}

// ---------------------------------------------------------------- Events

/// Gives the task that runs the handler, if there is one.
fn handle(event: Event) -> Option<*mut Object> {
    let s = state();
    let (id, wire) = match &event {
        Event::Enter(id) => {
            // Text that is not valid has not been written, so a handler would use an old value.
            if s.drafts.get(id).is_some_and(|d| d.invalid) {
                return None;
            }
            return s.enters.get(id).cloned().and_then(start_handler);
        }
        // The widget may be gone, if an earlier event in the same moment removed it.
        Event::Click(id) | Event::Write(id, _) | Event::Tick(id, _) => (*id, s.wires.get(id).cloned()?),
        Event::Refresh | Event::Close => return None,
    };
    let mut room: Room = [0; 8];
    match (event, wire) {
        (Event::Click(_), Wire::Call(function)) => return start_handler(function),
        (Event::Click(_), Wire::Act(function)) => {
            let error = function.run();
            if !error.is_null() {
                report(error);
                unsafe { invar_drop_object(error) };
            }
        }
        (Event::Tick(_, on), Wire::Field(bound)) => {
            unsafe { room.as_mut_ptr().cast::<bool>().write(on) };
            bound.write(room);
        }
        (Event::Write(_, text), Wire::Field(bound)) if bound.is_text => {
            unsafe { room.as_mut_ptr().cast::<*mut Text>().write(make(&[&text])) };
            bound.write(room);
        }
        (Event::Write(_, text), Wire::Field(bound)) => {
            let typed = bound.form.and_then(|form| read_field(form, &text));
            let invalid = typed.is_none();
            let value = typed.map_or_else(|| bound.read(), |typed| place(typed, bound.ty));
            if !invalid {
                bound.write(value);
            }
            state().drafts.insert(id, Draft { text, value, invalid });
        }
        _ => {}
    }
    None
}

fn start_handler(function: Function) -> Option<*mut Object> {
    unsafe extern "C" fn run(function: *mut Object, _: *mut u8) -> *mut Object {
        let code = unsafe { *function.add(1).cast::<*const ()>() };
        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn(*mut Object) -> *mut Object>(code)(function) }
    }
    let (handlers, _) = state().scopes.clone()?;
    unsafe { tasks::start_local(&handlers, function.into_object(), run, None, Start::new(null())) }
}

/// A number or date as compiled code has it.
fn place(typed: Typed, ty: &Type) -> Room {
    let mut room: Room = [0; 8];
    let at = room.as_mut_ptr();
    unsafe {
        match typed {
            // The first bytes are the lowest ones.
            Typed::Whole(n) => at.cast::<u8>().copy_from_nonoverlapping(n.to_le_bytes().as_ptr(), ty.size()),
            Typed::Float(n) => at.cast::<f64>().write(n),
            Typed::Decimal(n) => at.cast::<Exact>().write(n.into()),
            Typed::Date(days) => at.cast::<i64>().write(days),
        }
    }
    room
}

/// Shows an error in the window, after those that wait already, as the user of the program should see it.
pub(super) fn report(error: *mut Object) {
    let text = unsafe {
        let message = match (*error).kind.message {
            0 => null_mut(),
            offset => *error.cast::<u8>().add(offset).cast::<*mut Text>(),
        };
        if message.is_null() {
            let text = invar_show_object(error);
            let shown = read(text).to_string();
            invar_drop(text);
            shown
        } else {
            read(message).to_string()
        }
    };
    state().errors.push_back(text);
}

// ---------------------------------------------------------------- Views

unsafe fn draw(shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity)) -> Node {
    let s = state();
    drop(std::mem::take(&mut s.wires));
    drop(std::mem::take(&mut s.enters));
    s.levels = vec![Level::new(0, 0)];
    // A view never waits, so it is not worth stopping.
    let was_cleaning = tasks::invar_cleaning(true);
    unsafe { view(shown) };
    tasks::invar_cleaning(was_cleaning);
    let s = state();
    let mut nodes = s.levels.pop().map(|level| level.nodes).unwrap_or_default();
    s.drafts.retain(|id, _| s.wires.contains_key(id));
    if nodes.len() == 1 && nodes[0].kind.holds_widgets() { nodes.remove(0) } else { Node { children: nodes, ..empty_node(Widget::Column) } }
}

fn empty_node(kind: Widget) -> Node {
    Node {
        id: 0,
        kind,
        text: String::new(),
        hint: String::new(),
        width: None,
        height: None,
        grow: (kind == Widget::Spacer).then_some(1.0),
        spacing: DEFAULT_SPACING,
        enabled: true,
        on: false,
        invalid: false,
        shortcut: None,
        children: Vec::new(),
    }
}

fn level() -> &'static mut Level {
    state().levels.last_mut().expect("a view is running")
}
fn pending() -> &'static mut Pending {
    state().pending.as_mut().expect("a widget is being described")
}

/// A view calls another one, at this place in the source.
#[unsafe(no_mangle)]
pub extern "C" fn invar_enter_view(place: u64) {
    let level = level();
    let calls = mix(&(level.calls, place));
    state().callers.push(std::mem::replace(&mut level.calls, calls));
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_leave_view() {
    level().calls = state().callers.pop().unwrap_or_default();
}

/// Begins to describe a widget. `place` is where the source names it, and `too_deep` the message for when widgets are inside each
/// other without end.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_widget(kind: i32, place: u64, too_deep: *const Text) {
    if level().depth > MAX_DEPTH {
        stop(unsafe { read(too_deep) });
    }
    state().pending = Some(Pending { node: empty_node(WIDGETS[kind as usize]), place, key: None, wire: None, enter: None });
}
/// Takes the text over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_widget_text(name: i32, text: *mut Text) {
    let node = &mut pending().node;
    let value = unsafe { read(text) };
    match name {
        0 => node.text = value.into(),
        1 => node.hint = value.into(),
        _ => node.shortcut = Shortcut::parse(value).ok(),
    }
    unsafe { invar_drop(text) };
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_number(name: i32, n: i64) {
    let node = &mut pending().node;
    let size = n.clamp(0, MAX_SIZE) as f32;
    match name {
        0 => node.width = Some(size),
        1 => node.height = Some(size),
        2 => node.grow = Some(size).filter(|g| *g > 0.0),
        _ => node.spacing = size,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_selected(on: bool) {
    pending().node.on = on;
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_key(hash: u64) {
    pending().key = Some(hash);
}
/// What happens on a click for 0, on Enter for 1, and for the action of a click for 2. Takes the function over. For an action that
/// is not allowed now it is null.
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_call(function: *mut Object, how: i32) {
    let pending = pending();
    if function.is_null() {
        pending.node.enabled = false;
        return;
    }
    let function = Function(function);
    match how {
        0 => pending.wire = Some(Wire::Call(function)),
        1 => pending.enter = Some(function),
        _ => pending.wire = Some(Wire::Act(function)),
    }
}
/// What a field is bound to. `form` is 0 for text, 1 for `Bool`, 2 for whole numbers from `low` to `high`, 3 for `Float`, 4 for
/// `Decimal` and 5 for `Date`. Takes the function over.
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_bind(access: *mut Object, form: i32, low: i64, high: u64, ty: &'static Type) {
    let is_text = form == 0;
    let form = match form {
        2 => Some(Form::Whole(low.into(), high.into())),
        3 => Some(Form::Float),
        4 => Some(Form::Decimal),
        5 => Some(Form::Date),
        _ => None,
    };
    pending().wire = Some(Wire::Field(Bound { access: Function(access), form, is_text, ty }));
}

/// The widget is described. What comes next is inside it.
#[unsafe(no_mangle)]
pub extern "C" fn invar_open_widget() {
    let Some(Pending { mut node, place, key, wire, enter }) = state().pending.take() else { return };
    let level = level();
    let base = mix(&(level.parent, level.calls, place, key));
    let count = level.seen.entry(base).or_default();
    *count += 1;
    node.id = mix(&(base, *count));
    if let Some(Wire::Field(bound)) = &wire {
        fill_field(&mut node, bound);
    }
    let s = state();
    if let Some(wire) = wire {
        s.wires.insert(node.id, wire);
    }
    if let Some(enter) = enter {
        s.enters.insert(node.id, enter);
    }
    s.levels.push(Level::new(node.id, level.depth + 1));
    s.open.push(node);
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_close_widget() {
    let s = state();
    if let (Some(mut node), Some(inside)) = (s.open.pop(), s.levels.pop()) {
        node.children = inside.nodes;
        level().nodes.push(node);
    }
}

fn fill_field(node: &mut Node, bound: &Bound) {
    let mut value = bound.read();
    let at = value.as_mut_ptr();
    let Some(form) = bound.form else {
        unsafe {
            if bound.is_text {
                let text = *at.cast::<*mut Text>();
                node.text = read(text).into();
                invar_drop(text);
            } else {
                node.on = *at.cast::<bool>();
            }
        }
        return;
    };
    if let Some(draft) = state().drafts.get(&node.id).filter(|d| bound.is_same(&d.value, &value)) {
        (node.text, node.invalid) = (draft.text.clone(), draft.invalid);
        return;
    }
    state().drafts.remove(&node.id);
    // An empty field can show its hint, and reads as zero.
    let is_zero = || read_field(form, "").is_some_and(|zero| bound.is_same(&place(zero, bound.ty), &value));
    if node.hint.is_empty() || !is_zero() {
        unsafe {
            let text = bound.ty.text_of(value.as_ptr().cast());
            node.text = read(text).into();
            invar_drop(text);
        }
    }
}
