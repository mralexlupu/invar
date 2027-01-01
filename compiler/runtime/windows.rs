//! Windows of compiled programs.
//!
//! A view is a function that describes its widgets, one after another, to this module. That works out which widget is which,
//! and remembers what each one does. The toolkit, which is the same as the interpreter's, runs on the first thread.
//!
//! The program does one thing after another: while a handler waits for a file or a dialog, no other handler runs.

use super::collections::Type;
use super::entities::Entity;
use super::fields::{Form, Typed, read_field};
use super::numbers::Exact;
use super::tasks::Hub;
use super::ui::{Ask, Ends, Event, Frontend, Kind as Widget, Link, Message, Node, Reply, Screen, Shortcut, connect, serve};
use super::{Object, Text, invar_drop, invar_drop_object, invar_show_object, make, read, stop};
use std::cell::UnsafeCell;
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ptr::null_mut;

/// Views can contain themselves, so there has to be an end to it.
const MAX_DEPTH: usize = 100;
const DEFAULT_SPACING: f32 = 8.0;
const MAX_SIZE: i64 = 100_000;

const WIDGETS: [Widget; 13] = [
    Widget::Column, Widget::Row, Widget::Scroll, Widget::Spacer, Widget::Text, Widget::Heading, Widget::Button, Widget::ListItem, Widget::Checkbox,
    Widget::TextField, Widget::TextArea, Widget::NumberField, Widget::DateField,
];

/// Room for a value of any type.
type Room = [u128; 8];

/// A closure that this module holds.
struct Function(*mut Object);
impl Drop for Function {
    fn drop(&mut self) {
        unsafe { invar_drop_object(self.0) };
    }
}
impl Function {
    /// The address of its code, which comes right after the start of the object.
    fn code(&self) -> *const () {
        unsafe { *self.0.add(1).cast::<*const ()>() }
    }
    /// Runs a handler. Gives its error, or null.
    fn run(&self) -> *mut Object {
        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn(*mut Object) -> *mut Object>(self.code())(self.0) }
    }
}

/// What a field is bound to.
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

enum Wire {
    Call(Function),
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
    errors: VecDeque<String>,
}

/// Only the program's thread gets here.
struct Shared(UnsafeCell<Option<State>>);
unsafe impl Sync for Shared {}
static STATE: Shared = Shared(UnsafeCell::new(None));

#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    unsafe { (*STATE.0.get()).get_or_insert_with(State::default) }
}

// ---------------------------------------------------------------- Both threads

/// Runs the program on a thread of its own, and its windows on this one.
pub(super) fn start_with(run: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<std::thread::JoinHandle<()>>, program: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let (link, ends): (Link, Ends) = connect(Hub::new());
    let thread = run(Box::new(move || {
        state().link = Some(link);
        program();
        // This ends what the other thread does.
        state().link = None;
    }))?;
    serve(ends, &mut *frontend());
    let _ = thread.join();
    Ok(())
}

#[cfg(not(feature = "remote"))]
fn frontend() -> Box<dyn Frontend> {
    Box::new(super::desktop::Desktop)
}
/// For tests: a socket, on the other side of which somebody looks at the windows.
#[cfg(feature = "remote")]
fn frontend() -> Box<dyn Frontend> {
    let path = std::env::var("INVAR_WINDOWS").expect("the path of a socket in INVAR_WINDOWS");
    let socket = std::os::unix::net::UnixStream::connect(path).expect("somebody at the socket");
    let from = std::io::BufReader::new(socket.try_clone().expect("a second end"));
    Box::new(super::remote::Remote { from, to: socket })
}

fn link() -> &'static Link {
    state().link.as_ref().expect("the program runs")
}

/// Asks the user for a path, for saving if there is a name. Gives null if the user cancelled, and `why` gets a problem.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_ask_path(name: *const Text, why: *mut *mut Text) -> *mut Text {
    let question = if name.is_null() { Ask::OpenPath } else { Ask::SavePath(unsafe { read(name) }.into()) };
    link().send(Message::Ask(question));
    loop {
        let answer = match link().from.recv() {
            Ok(Reply::Answer(answer)) => answer,
            Ok(Reply::Event(_) | Reply::Failed(_)) => continue,
            Err(_) => Err("the dialog closed unexpectedly".into()),
        };
        return match answer {
            Ok(path) => path.map_or(null_mut(), |path| make(&[&path])),
            Err(problem) => {
                unsafe { *why = make(&[&problem]) };
                null_mut()
            }
        };
    }
}

/// Shows a window until the user closes it. The result is null, or what went wrong.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_run_window(title: *const Text, shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity)) -> *mut Text {
    if std::mem::replace(&mut state().is_open, true) {
        return make(&["a window is already open"]);
    }
    let problem = unsafe { run_window(read(title), shown, view) };
    let s = state();
    s.is_open = false;
    // Dropping a function can free much, but never runs the program's code.
    drop(std::mem::take(&mut s.wires));
    drop(std::mem::take(&mut s.enters));
    s.drafts.clear();
    let unseen = std::mem::take(&mut s.errors).pop_front().map(|error| format!("after the window closed: {error}"));
    problem.or(unseen).map_or(null_mut(), |problem| make(&[&problem]))
}

unsafe fn run_window(title: &str, shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity)) -> Option<String> {
    let root = unsafe { draw(shown, view) };
    link().send(Message::Open(title.into(), Screen { root, error: None }));
    loop {
        let event = match link().from.recv() {
            Ok(Reply::Event(Event::Close)) | Err(_) => return None,
            Ok(Reply::Event(event)) => event,
            Ok(Reply::Failed(problem)) => return Some(problem),
            Ok(Reply::Answer(_)) => continue,
        };
        handle(event);
        let error = state().errors.pop_front().or_else(super::stores::save_problem);
        let root = unsafe { draw(shown, view) };
        link().send(Message::Show(Screen { root, error }, true));
    }
}

// ---------------------------------------------------------------- Events

fn handle(event: Event) {
    let s = state();
    let (id, wire) = match &event {
        Event::Enter(id) => {
            // Text that is not valid has not been written, so a handler would use an old value.
            if s.drafts.get(id).is_some_and(|d| d.invalid) {
                return;
            }
            if let Some(function) = s.enters.remove(id) {
                run(&function);
            }
            return;
        }
        Event::Click(id) | Event::Write(id, _) | Event::Tick(id, _) => match s.wires.remove(id) {
            Some(wire) => (*id, wire),
            // The widget may be gone, if an earlier event in the same moment removed it.
            None => return,
        },
        Event::Refresh | Event::Close => return,
    };
    let mut room: Room = [0; 8];
    match (event, wire) {
        (Event::Click(_), Wire::Call(function)) => run(&function),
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
            s.drafts.insert(id, Draft { text, value, invalid });
        }
        _ => {}
    }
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

fn run(function: &Function) {
    let error = function.run();
    if error.is_null() {
        return;
    }
    // An error as the user of the program should see it.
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
    unsafe { invar_drop_object(error) };
    state().errors.push_back(text);
}

// ---------------------------------------------------------------- Views

unsafe fn draw(shown: *mut Entity, view: unsafe extern "C" fn(*mut Entity)) -> Node {
    let s = state();
    drop(std::mem::take(&mut s.wires));
    drop(std::mem::take(&mut s.enters));
    s.levels = vec![Level::new(0, 0)];
    unsafe { view(shown) };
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
/// What a click does, or Enter. Takes the function over. For an action that is not allowed now it is null.
#[unsafe(no_mangle)]
pub extern "C" fn invar_widget_call(function: *mut Object, on_enter: bool) {
    let pending = pending();
    if function.is_null() {
        pending.node.enabled = false;
    } else if on_enter {
        pending.enter = Some(Function(function));
    } else {
        pending.wire = Some(Wire::Call(Function(function)));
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
