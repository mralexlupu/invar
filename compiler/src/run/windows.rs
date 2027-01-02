//! Runs views and handles what the user does in a window.

use super::*;
use crate::check::widget_at;
use super::turns::Wait;
use crate::tasks::{Outcome, Task};
use crate::ui::{Ask, Event, Kind, Link, Message, Node, Reply, Screen};
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

/// Views can contain themselves, so there has to be an end to it.
const MAX_DEPTH: usize = 100;
const DEFAULT_SPACING: f32 = 8.0;
const MAX_SIZE: i64 = 100_000;
/// How long the window waits for a handler, so that quick ones show their result at once.
const PATIENCE: Duration = Duration::from_millis(50);
/// How often the window changes on its own, at most.
const FRAME: Duration = Duration::from_millis(33);

/// What a widget is connected to.
#[derive(Clone)]
enum Wire<'a> {
    Call(Value<'a>, Span),
    /// An action, what it belongs to and the values it was described with.
    Act(usize, Value<'a>, Vec<Value<'a>>, Span),
    Field(Place<'a>),
}

/// What the user typed, while the bound field still holds the value it led to.
struct Draft<'a> {
    text: String,
    value: Value<'a>,
    invalid: bool,
}

pub(super) struct Window<'a> {
    link: Link,
    is_open: bool,
    /// The handlers that run, and what `ui.start` started, while the window is open.
    scopes: Option<(Arc<Scope<'a>>, Arc<Scope<'a>>)>,
    /// What came from the other side and nobody has taken yet.
    events: VecDeque<Event>,
    failed: Option<String>,
    answer: Option<Result<Option<String>, String>>,
    /// The other side is gone.
    is_cut: bool,
    /// A dialog is open.
    is_asking: bool,
    /// What the window shows on top, and what it shows after that.
    error: Option<String>,
    errors: VecDeque<String>,
    wires: HashMap<u64, Wire<'a>>,
    /// What Enter does in a field.
    enters: HashMap<u64, (Value<'a>, Span)>,
    drafts: HashMap<u64, Draft<'a>>,
    /// Where the names of each `for var` around the current widget come from.
    bound: Vec<(&'a str, Place<'a>)>,
    /// The widgets that are being made, each inside the one before, and what is inside them so far. The first level is
    /// the window itself.
    making: Vec<Making<'a>>,
    levels: Vec<Level>,
    /// What to go back to after each view that is used in another one.
    calls: Vec<(u64, Vec<(&'a str, Place<'a>)>)>,
}

/// A widget that is being made.
struct Making<'a> {
    node: Node,
    key: Option<Value<'a>>,
    wire: Option<Wire<'a>>,
    enter: Option<(Value<'a>, Span)>,
}

impl Window<'_> {
    pub(super) fn new(link: Link) -> Self {
        Window {
            link,
            is_open: false,
            scopes: None,
            events: VecDeque::new(),
            failed: None,
            answer: None,
            is_cut: false,
            is_asking: false,
            error: None,
            errors: VecDeque::new(),
            wires: HashMap::new(),
            enters: HashMap::new(),
            drafts: HashMap::new(),
            bound: Vec::new(),
            making: Vec::new(),
            levels: Vec::new(),
            calls: Vec::new(),
        }
    }

    /// Sorts what has come from the other side.
    fn receive(&mut self) {
        loop {
            match self.link.from.try_recv() {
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

/// The widgets inside one other widget, while they are being made.
struct Level {
    parent: u64,
    /// The view calls that led here.
    calls: u64,
    nodes: Vec<Node>,
    /// How often each place in the source, or each key, has made a widget here.
    seen: HashMap<u64, u64>,
}

impl Level {
    fn new(parent: u64) -> Self {
        Level { parent, calls: 0, nodes: Vec::new(), seen: HashMap::new() }
    }
    fn id(&mut self, span: Span, key: Option<&Value>) -> u64 {
        let base = mix(&(self.parent, self.calls, span, key));
        let count = self.seen.entry(base).or_default();
        *count += 1;
        mix(&(base, *count))
    }
}

fn mix(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn empty_node(id: u64, kind: Kind) -> Node {
    Node {
        id,
        kind,
        text: String::new(),
        hint: String::new(),
        width: None,
        height: None,
        grow: (kind == Kind::Spacer).then_some(1.0),
        spacing: DEFAULT_SPACING,
        enabled: true,
        on: false,
        invalid: false,
        shortcut: None,
        children: Vec::new(),
    }
}

impl<'a> Machine<'a, '_> {
    /// The functions of the module `ui`.
    pub fn call_ui(&mut self, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        match (name, first) {
            ("start", function) => match &self.window.scopes {
                Some((_, tasks)) => self.start(&tasks.clone(), function, span),
                None => crash(span, "`ui.start` works only while a window is open"),
            },
            ("today", _) => Ok(Value::Date(today())),
            ("run", Value::Str(title)) => self.open_window(&title, second, span),
            ("ask_save_path", Value::Str(name)) => self.ask(Ask::SavePath(name.to_string())),
            ("ask_open_path", _) => self.ask(Ask::OpenPath),
            _ => unsupported(span, &format!("`ui.{name}`")),
        }
    }

    fn ask(&mut self, question: Ask) -> Eval<'a> {
        if self.is_task {
            return self.failure("UiError", "a parallel task cannot open a dialog");
        }
        let result = self.wait(Wait::User, |m| (!std::mem::replace(&mut m.window.is_asking, true)).then_some(()));
        if let Err(halt) = result {
            return self.halted(halt, Span::default());
        }
        self.window.answer = None;
        self.window.link.send(Message::Ask(question));
        let answer = self.wait(Wait::Outside, |m| {
            m.window.receive();
            m.window.answer.take().or_else(|| m.window.is_cut.then(|| Err("the dialog closed unexpectedly".into())))
        });
        self.window.is_asking = false;
        match answer {
            Ok(Ok(path)) => Ok(path.map_or(Value::None, Value::text)),
            Ok(Err(problem)) => self.failure("UiError", problem),
            Err(halt) => self.halted(halt, Span::default()),
        }
    }

    fn open_window(&mut self, title: &str, shown: Value<'a>, span: Span) -> Eval<'a> {
        if self.is_task {
            return self.failure("UiError", "a parallel task cannot open a window");
        }
        if self.window.is_open {
            return self.failure("UiError", "a window is already open");
        }
        self.window.is_open = true;
        let new = || Scope::new(self.hub.clone(), self.token.clone(), false);
        let (handlers, tasks) = (new(), new());
        self.window.scopes = Some((handlers.clone(), tasks.clone()));
        let mut result = self.run_window(title, &shown, span);
        // Handlers finish what they do, such as saving a file, unless the program itself is stopping.
        tasks.cancel();
        if result.is_err() {
            handlers.cancel();
        }
        for scope in [handlers, tasks] {
            if let Some(Outcome::Crashed(diag)) = self.finish_scope(&scope).as_deref()
                && !matches!(result, Err(Stop::Crash(_)))
            {
                result = Err(Stop::Crash(diag.clone()));
            }
        }
        let window = &mut self.window;
        window.scopes = None;
        window.is_open = false;
        window.wires.clear();
        window.enters.clear();
        window.drafts.clear();
        window.events.clear();
        window.error = None;
        let unseen = std::mem::take(&mut window.errors).pop_front();
        match unseen {
            Some(error) if result.is_ok() => self.failure("UiError", format!("after the window closed: {error}")),
            _ => result,
        }
    }

    fn run_window(&mut self, title: &str, shown: &Value<'a>, span: Span) -> Eval<'a> {
        let mut screen = Screen { root: self.draw(shown, span)?, error: None };
        self.window.link.send(Message::Open(title.into(), screen.clone()));
        let (mut drawn, mut drawn_at) = (self.turns.done, Instant::now());
        loop {
            let next = self.wait(Wait::User, |m| {
                m.window.receive();
                let window = &mut m.window;
                if window.has_crashed() {
                    return Some(Next::Crash);
                }
                if let Some(problem) = window.failed.take() {
                    return Some(Next::Failed(problem));
                }
                if let Some(event) = window.events.pop_front() {
                    return Some(Next::Event(event));
                }
                if window.is_cut {
                    return Some(Next::Closed);
                }
                if m.turns.done != drawn || (window.error.is_none() && !window.errors.is_empty()) {
                    let due = drawn_at + FRAME;
                    if Instant::now() >= due {
                        return Some(Next::Draw);
                    }
                    m.turns.look_again_at(due);
                }
                None
            });
            let is_event = match next {
                Ok(Next::Crash | Next::Closed | Next::Event(Event::Close)) => return Ok(Value::Void),
                Ok(Next::Failed(problem)) => return self.failure("UiError", problem),
                Ok(Next::Event(event)) => {
                    self.window.error = None;
                    match self.handle(event) {
                        Ok(Some(task)) => self.wait_for_handler(&task),
                        Ok(None) => {}
                        Err(Stop::Fail(error) | Stop::Leave(error, _)) => self.report(&error),
                        Err(stop @ Stop::Crash(_)) => return Err(stop),
                        Err(_) => {}
                    }
                    if self.window.has_crashed() {
                        return Ok(Value::Void);
                    }
                    true
                }
                Ok(Next::Draw) => false,
                Err(halt) => {
                    self.close_window();
                    return self.halted(halt, span);
                }
            };
            if self.window.error.is_none() {
                self.window.error = self.window.errors.pop_front().or_else(|| self.save_problem());
            }
            let new = Screen { root: self.draw(shown, span)?, error: self.window.error.clone() };
            (drawn, drawn_at) = (self.turns.done, Instant::now());
            if is_event || new != screen {
                screen = new;
                self.window.link.send(Message::Show(screen.clone(), is_event));
            }
        }
    }

    /// Gives a handler a moment, or as long as it takes if it asks the user something.
    fn wait_for_handler(&mut self, task: &Task<'a>) {
        let until = Instant::now() + PATIENCE;
        // If this is cancelled, the window finds out next.
        let _ = self.wait(Wait::User, |m| {
            m.window.receive();
            if task.outcome().is_some() || m.window.has_crashed() || m.window.is_cut {
                return Some(());
            }
            if !m.window.is_asking {
                if Instant::now() >= until {
                    return Some(());
                }
                m.turns.look_again_at(until);
            }
            None
        });
    }

    /// Closes the window for a program that goes on without it.
    fn close_window(&mut self) {
        self.window.link.send(Message::End);
        let _ = self.wait(Wait::Outside, |m| {
            m.window.receive();
            let is_closed = m.window.events.contains(&Event::Close) || m.window.failed.take().is_some() || m.window.is_cut;
            is_closed.then_some(())
        });
    }

    /// Whether the tasks of this scope belong to the window, which shows their errors.
    pub(super) fn is_window_scope(&self, scope: &Arc<Scope<'a>>) -> bool {
        self.window.scopes.as_ref().is_some_and(|(handlers, tasks)| Arc::ptr_eq(handlers, scope) || Arc::ptr_eq(tasks, scope))
    }

    /// Shows an error in the window, after those that wait already.
    pub(super) fn report(&mut self, error: &Value<'a>) {
        let text = self.explain(error);
        self.window.errors.push_back(text);
    }

    /// An error as the user of the program should see it.
    fn explain(&self, error: &Value<'a>) -> String {
        if let Value::Data(id, fields) = error
            && let Some(Value::Str(message)) = self.data_field(*id, "message").map(|i| &fields[i])
        {
            return message.to_string();
        }
        self.show(error)
    }

    // ------------------------------------------------------------ Events

    /// Gives the task that runs the handler, if there is one.
    fn handle(&mut self, event: Event) -> Eval<'a, Option<Arc<Task<'a>>>> {
        if let Event::Enter(id) = event {
            // Text that is not valid has not been written, so a handler would use an old value.
            if self.window.drafts.get(&id).is_some_and(|d| d.invalid) {
                return Ok(None);
            }
            let Some((function, span)) = self.window.enters.get(&id).cloned() else { return Ok(None) };
            return self.start_handler(function, span);
        }
        let (Event::Click(id) | Event::Write(id, _) | Event::Tick(id, _)) = event else { return Ok(None) };
        // The widget may be gone, if an earlier event in the same moment removed it.
        let Some(wire) = self.window.wires.get(&id).cloned() else { return Ok(None) };
        match (event, wire) {
            (Event::Click(_), Wire::Call(function, span)) => self.start_handler(function, span),
            (Event::Click(_), Wire::Act(action, this, mut args, span)) => {
                self.call_declared(action, Some(&this), &mut args, 0, span).map(|_| None)
            }
            (Event::Tick(_, on), Wire::Field(place)) => self.write_place(&place, Value::Bool(on)).map(|()| None),
            (Event::Write(id, text), Wire::Field(place)) => {
                let current = self.read(&place.root, &place.steps)?;
                if let Value::Str(_) = current {
                    return self.write_place(&place, Value::text(text)).map(|()| None);
                }
                let parsed = parse_like(&current, &text);
                let (invalid, value) = (parsed.is_none(), parsed.unwrap_or(current));
                if !invalid {
                    self.write_place(&place, value.clone())?;
                }
                self.window.drafts.insert(id, Draft { text, value, invalid });
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn start_handler(&mut self, function: Value<'a>, span: Span) -> Eval<'a, Option<Arc<Task<'a>>>> {
        let Some((handlers, _)) = self.window.scopes.clone() else { return Ok(None) };
        match self.start(&handlers, function, span)? {
            Value::Task(started) => Ok(Some(started.task.clone())),
            _ => Ok(None),
        }
    }

    fn write_place(&mut self, place: &Place<'a>, value: Value<'a>) -> Eval<'a, ()> {
        self.update(&place.root, &place.steps, &mut |current| {
            *current = value.clone();
            Ok(())
        })
    }

    // ------------------------------------------------------------ Views

    fn draw(&mut self, shown: &Value<'a>, span: Span) -> Eval<'a, Node> {
        let window = &mut self.window;
        window.wires.clear();
        window.enters.clear();
        window.making.clear();
        window.calls.clear();
        window.levels = vec![Level::new(0)];
        if let Value::Entity(entity) = shown
            && let Some(view) = self.program.views.iter().find(|v| v.owner == Some(entity.ty) && v.is_main)
        {
            self.enter_view(span);
            let result = self.enter(view.code, &mut [], shown, 0, span);
            self.leave_view();
            result?;
        }
        let window = &mut self.window;
        let mut nodes = window.levels.pop().map_or(Vec::new(), |level| level.nodes);
        window.drafts.retain(|id, _| window.wires.contains_key(id));
        Ok(if nodes.len() == 1 && nodes[0].kind.holds_widgets() { nodes.remove(0) } else { Node { children: nodes, ..empty_node(0, Kind::Column) } })
    }

    /// Code of the program uses another view here, or the window its main one.
    pub(super) fn enter_view(&mut self, span: Span) {
        let bound = std::mem::take(&mut self.window.bound);
        if let Some(level) = self.window.levels.last_mut() {
            let calls = mix(&(level.calls, span));
            let outer = std::mem::replace(&mut level.calls, calls);
            self.window.calls.push((outer, bound));
        }
    }

    pub(super) fn leave_view(&mut self) {
        if let (Some((calls, bound)), Some(level)) = (self.window.calls.pop(), self.window.levels.last_mut()) {
            level.calls = calls;
            self.window.bound = bound;
        }
    }

    /// Begins a widget, which the source names at `span`.
    pub(super) fn begin_widget(&mut self, widget: usize, span: Span) -> Eval<'a, ()> {
        if self.window.levels.len() > MAX_DEPTH + 1 {
            return crash(span, "widgets are inside each other too deeply; does a view contain itself without end?");
        }
        self.window.making.push(Making { node: empty_node(0, widget_at(widget).kind), key: None, wire: None, enter: None });
        Ok(())
    }

    fn making(&mut self) -> &mut Making<'a> {
        self.window.making.last_mut().expect("a widget has begun")
    }

    /// Gives the widget a value for one of its parameters.
    pub(super) fn set_widget(&mut self, param: &str, value: Value<'a>) {
        let making = self.making();
        let node = &mut making.node;
        match (param, value) {
            ("text", Value::Str(text)) => node.text = text.to_string(),
            ("hint", Value::Str(text)) => node.hint = text.to_string(),
            ("shortcut", Value::Str(text)) => node.shortcut = crate::ui::Shortcut::parse(&text).ok(),
            ("selected", Value::Bool(on)) => node.on = on,
            ("key", value) => making.key = Some(value),
            (_, Value::Int(n)) => {
                let size = n.clamp(0, MAX_SIZE) as f32;
                match param {
                    "width" => node.width = Some(size),
                    "height" => node.height = Some(size),
                    "grow" => node.grow = Some(size).filter(|g| *g > 0.0),
                    _ => node.spacing = size,
                }
            }
            _ => {}
        }
    }

    pub(super) fn set_handler(&mut self, function: Value<'a>, is_enter: bool, span: Span) {
        let making = self.making();
        if is_enter { making.enter = Some((function, span)) } else { making.wire = Some(Wire::Call(function, span)) }
    }

    pub(super) fn bind_widget(&mut self, place: Place<'a>) {
        self.making().wire = Some(Wire::Field(place));
    }

    /// Notes what `action: books.issue(invoice)` calls, without running it. The widget is off if that is not allowed now.
    pub(super) fn set_action(&mut self, id: usize, this: Value<'a>, mut values: Vec<Value<'a>>, span: Span) -> Eval<'a, ()> {
        let when = self.program.functions[id].action.flatten();
        let is_allowed = !matches!(&this, Value::Entity(e) if e.removed.get())
            && match when {
                Some(when) => self.enter(when, &mut values, &this, 0, span)?.is_true(),
                None => true,
            };
        let making = self.making();
        making.wire = is_allowed.then_some(Wire::Act(id, this, values, span));
        making.node.enabled = is_allowed;
        Ok(())
    }

    /// For an action of something that is not there.
    pub(super) fn set_no_action(&mut self) {
        let making = self.making();
        (making.wire, making.node.enabled) = (None, false);
    }

    /// All parameters are there. What is made until `end_widget` is inside it if it `holds` widgets.
    pub(super) fn fill_widget(&mut self, holds: bool, span: Span) -> Eval<'a, ()> {
        let Some(mut making) = self.window.making.pop() else { return Ok(()) };
        if let Some(level) = self.window.levels.last_mut() {
            making.node.id = level.id(span, making.key.as_ref());
        }
        if let Some(Wire::Field(place)) = &making.wire {
            let value = self.read(&place.root, &place.steps)?;
            self.fill_field(&mut making.node, value);
        }
        if let Some(wire) = making.wire.take() {
            self.window.wires.insert(making.node.id, wire);
        }
        if let Some(enter) = making.enter.take() {
            self.window.enters.insert(making.node.id, enter);
        }
        if holds {
            self.window.levels.push(Level::new(making.node.id));
        }
        self.window.making.push(making);
        Ok(())
    }

    pub(super) fn end_widget(&mut self, holds: bool) {
        let Some(mut making) = self.window.making.pop() else { return };
        if holds && let Some(inside) = self.window.levels.pop() {
            making.node.children = inside.nodes;
        }
        if let Some(level) = self.window.levels.last_mut() {
            level.nodes.push(making.node);
        }
    }

    /// The code inside a widget left it early, so there is no such widget.
    pub(super) fn drop_widget(&mut self) {
        self.window.making.pop();
        self.window.levels.pop();
    }

    /// Notes where a name of the element of `for var` is stored.
    pub(super) fn bind_name(&mut self, name: &'a str, place: Place<'a>) {
        self.window.bound.push((name, place));
    }

    pub(super) fn bound_place(&self, name: &str) -> Option<Place<'a>> {
        self.window.bound.iter().rev().find(|(n, _)| *n == name).map(|(_, place)| place.clone())
    }

    /// Forgets the names of the innermost `for var`.
    pub(super) fn unbind(&mut self, count: usize) {
        let left = self.window.bound.len().saturating_sub(count);
        self.window.bound.truncate(left);
    }

    fn fill_field(&mut self, node: &mut Node, value: Value<'a>) {
        match &value {
            Value::Bool(on) => node.on = *on,
            Value::Str(text) => node.text = text.to_string(),
            _ => {
                if let Some(draft) = self.window.drafts.get(&node.id).filter(|d| d.value == value) {
                    (node.text, node.invalid) = (draft.text.clone(), draft.invalid);
                    return;
                }
                self.window.drafts.remove(&node.id);
                // An empty field can show its hint, and reads as zero.
                if node.hint.is_empty() || parse_like(&value, "").as_ref() != Some(&value) {
                    node.text = self.show(&value);
                }
            }
        }
    }
}

/// Reads text as a value of the same type as another one. An empty number is zero.
fn parse_like<'a>(like: &Value<'a>, text: &str) -> Option<Value<'a>> {
    // Input methods also write wide digits and signs.
    let plain = |c: char| match c {
        '！'..='～' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
        '−' => '-',
        _ => c,
    };
    let text: String = text.trim().chars().map(plain).collect();
    let text = text.as_str();
    let whole = if text.is_empty() { "0" } else { text };
    // Someone who is typing `12.50` first types `12.`.
    let number = match whole.strip_suffix('.') {
        Some(start) if start.ends_with(|c: char| c.is_ascii_digit()) && !start.contains('.') => start,
        _ => whole,
    };
    match like {
        Value::Int(_) => whole.parse().ok().map(Value::Int),
        Value::Sized(name, _) => {
            let (low, high) = sized_range(name);
            whole.parse().ok().filter(|n| (low..=high).contains(n)).map(|n| Value::Sized(name, n))
        }
        Value::Float(_) => {
            let plain = number.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
            number.parse::<f64>().ok().filter(|n| plain && n.is_finite()).map(Value::Float)
        }
        Value::Decimal(_) => Decimal::parse(number).map(Value::Decimal),
        Value::Date(_) => parse_date(text).map(Value::Date),
        _ => None,
    }
}
