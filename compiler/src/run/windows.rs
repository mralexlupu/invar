//! Runs views and handles what the user does in a window.

use super::*;
use crate::check::{Wants, WidgetInfo, find_widget};
use crate::ui::{Ask, Event, Kind, Link, Message, Node, Reply, Screen};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Views can contain themselves, so there has to be an end to it.
const MAX_DEPTH: usize = 100;
const DEFAULT_SPACING: f32 = 8.0;
const MAX_SIZE: i64 = 100_000;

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
    wires: HashMap<u64, Wire<'a>>,
    drafts: HashMap<u64, Draft<'a>>,
    /// Where the names of each `for var` around the current widget come from.
    pub(super) bound: Vec<(&'a str, Place<'a>)>,
}

impl Window<'_> {
    pub(super) fn new(link: Link) -> Self {
        Window { link, is_open: false, wires: HashMap::new(), drafts: HashMap::new(), bound: Vec::new() }
    }
}

/// The widgets inside one other widget, while they are being made.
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
        children: Vec::new(),
    }
}

impl<'a> Machine<'a, '_> {
    /// The functions of the module `ui`.
    pub fn call_ui(&mut self, name: &str, first: Value<'a>, second: Value<'a>, span: Span) -> Eval<'a> {
        match (name, first) {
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
        let link = &self.window.link;
        let answer = link.to.send(Message::Ask(question)).ok().and_then(|()| link.from.recv().ok());
        match answer {
            Some(Reply::Answer(Ok(path))) => Ok(path.map_or(Value::None, Value::text)),
            Some(Reply::Answer(Err(problem))) => self.failure("UiError", problem),
            _ => self.failure("UiError", "the dialog closed unexpectedly"),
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
        let result = self.run_window(title, &shown, span);
        self.window.is_open = false;
        self.window.wires.clear();
        self.window.drafts.clear();
        result
    }

    fn run_window(&mut self, title: &str, shown: &Value<'a>, span: Span) -> Eval<'a> {
        let mut message = Message::Open(title.into(), Screen { root: self.draw(shown, span)?, error: None });
        loop {
            let sent = self.window.link.to.send(message).is_ok();
            // The user sees the new screen by now, and the program has nothing else to do.
            self.free_circles_while_idle();
            let reply = if sent { self.window.link.from.recv().ok() } else { None };
            let error = match reply {
                Some(Reply::Event(Event::Close)) | None => return Ok(Value::Void),
                Some(Reply::Failed(problem)) => return self.failure("UiError", problem),
                Some(Reply::Event(event)) => match self.handle(event) {
                    Err(Stop::Fail(error) | Stop::Leave(error, _)) => Some(self.explain(&error)),
                    Err(stop @ Stop::Crash(_)) => return Err(stop),
                    _ => None,
                },
                Some(Reply::Answer(_)) => None,
            };
            let error = error.or_else(|| self.save_problem());
            message = Message::Show(Screen { root: self.draw(shown, span)?, error });
        }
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

    fn handle(&mut self, event: Event) -> Eval<'a, ()> {
        let (Event::Click(id) | Event::Write(id, _) | Event::Tick(id, _)) = event else { return Ok(()) };
        // The widget may be gone, if an earlier event in the same moment removed it.
        let Some(wire) = self.window.wires.get(&id).cloned() else { return Ok(()) };
        match (event, wire) {
            (Event::Click(_), Wire::Call(function, span)) => self.call_value(&function, Vec::new(), span).map(|_| ()),
            (Event::Click(_), Wire::Act(action, this, args, span)) => {
                self.call_declared(action, Some(this), args, span).map(|_| ())
            }
            (Event::Tick(_, on), Wire::Field(place)) => self.write_place(&place, Value::Bool(on)),
            (Event::Write(id, text), Wire::Field(place)) => {
                let current = self.read(&place)?;
                if let Value::Str(_) = current {
                    return self.write_place(&place, Value::text(text));
                }
                let parsed = parse_like(&current, &text);
                let (invalid, value) = (parsed.is_none(), parsed.unwrap_or(current));
                if !invalid {
                    self.write_place(&place, value.clone())?;
                }
                self.window.drafts.insert(id, Draft { text, value, invalid });
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn write_place(&mut self, place: &Place<'a>, value: Value<'a>) -> Eval<'a, ()> {
        self.update(place, &mut |current| {
            *current = value.clone();
            Ok(())
        })
    }

    // ------------------------------------------------------------ Views

    fn draw(&mut self, shown: &Value<'a>, span: Span) -> Eval<'a, Node> {
        self.window.wires.clear();
        let mut level = Level::new(0, 0);
        if let Value::Entity(entity) = shown
            && let Some(view) = self.program.views.iter().find(|v| v.owner == Some(entity.ty) && v.name().is_empty())
        {
            self.run_view(view.decl, Some(shown.clone()), Vec::new(), span, &mut level)?;
        }
        let window = &mut self.window;
        window.drafts.retain(|id, _| window.wires.contains_key(id));
        Ok(if level.nodes.len() == 1 && level.nodes[0].kind.holds_widgets() {
            level.nodes.remove(0)
        } else {
            Node { children: level.nodes, ..empty_node(0, Kind::Column) }
        })
    }

    fn run_view(&mut self, view: &'a View, this: Option<Value<'a>>, args: Vec<Value<'a>>, span: Span, level: &mut Level) -> Eval<'a, ()> {
        self.guard_stack(span)?;
        let mut env = Env { vars: Vec::new(), this };
        for (param, value) in view.params.iter().zip(args) {
            bind(&mut env, &param.name.text, value);
        }
        let outer_bound = std::mem::take(&mut self.window.bound);
        let calls = mix(&(level.calls, span));
        let outer_calls = std::mem::replace(&mut level.calls, calls);
        let result = self.view_block(&view.body, &mut env, level);
        level.calls = outer_calls;
        self.window.bound = outer_bound;
        match result {
            Err(Stop::Return(_)) => Ok(()),
            result => result,
        }
    }

    fn view_block(&mut self, block: &'a Block, env: &mut Env<'a>, level: &mut Level) -> Eval<'a, ()> {
        let size = env.vars.len();
        let result = block.stmts.iter().try_for_each(|stmt| self.view_stmt(stmt, env, level));
        env.vars.truncate(size);
        result
    }

    fn view_stmt(&mut self, stmt: &'a Stmt, env: &mut Env<'a>, level: &mut Level) -> Eval<'a, ()> {
        match &stmt.kind {
            StmtKind::For { variable, pattern, items, body } => self.view_loop(*variable, pattern, items, body, env, level),
            StmtKind::Widget { widget, children } => match &widget.kind {
                ExprKind::Call { function, args, .. } => self.widget(function, args, Some(children), env, level),
                _ => self.widget(widget, &[], Some(children), env, level),
            },
            StmtKind::Expr(expr) => self.view_expr(expr, env, level),
            _ => self.stmt(stmt, env).map(|_| ()),
        }
    }

    fn view_expr(&mut self, expr: &'a Expr, env: &mut Env<'a>, level: &mut Level) -> Eval<'a, ()> {
        match &expr.kind {
            ExprKind::If { condition, then, otherwise } => {
                if self.expr(condition, env)?.is_true() {
                    self.view_block(then, env, level)
                } else if let Some(otherwise) = otherwise {
                    self.view_expr(otherwise, env, level)
                } else {
                    Ok(())
                }
            }
            ExprKind::Match { value, arms } => {
                let value = self.expr(value, env)?;
                for arm in arms {
                    let size = env.vars.len();
                    if self.arm_fits(arm, &value, env)? {
                        let result = self.view_expr(&arm.body, env, level);
                        env.vars.truncate(size);
                        return result;
                    }
                    env.vars.truncate(size);
                }
                crash(expr.span, "no case matches; this is a bug in Invar")
            }
            ExprKind::Block(block) => self.view_block(block, env, level),
            ExprKind::Name(_) => self.widget(expr, &[], None, env, level),
            ExprKind::Call { function, args, .. } => {
                if let Some(Global::View(view)) = self.program.globals.get(&function.span) {
                    let view = &self.program.views[*view];
                    let this = env.this.clone().filter(|_| view.owner.is_some());
                    let values = self.header_args(args, &view.decl.params, env)?;
                    return self.run_view(view.decl, this, values, expr.span, level);
                }
                self.widget(function, args, None, env, level)
            }
            _ => self.expr(expr, env).map(|_| ()),
        }
    }

    fn view_loop(
        &mut self,
        variable: bool,
        pattern: &'a Pattern,
        items: &'a Expr,
        body: &'a Block,
        env: &mut Env<'a>,
        level: &mut Level,
    ) -> Eval<'a, ()> {
        let place = if variable { Some(self.place(items, env)?) } else { None };
        let list = match &place {
            Some(place) => self.read(place)?,
            None => self.expr(items, env)?,
        };
        let Value::List(list) = list else { return unsupported(items.span, "this loop") };
        for (index, item) in list.iter().enumerate() {
            let (size, bound) = (env.vars.len(), self.window.bound.len());
            self.matches(pattern, item, env)?;
            if let Some(place) = &place {
                let mut place = place.clone();
                place.steps.push(Step::Index(Value::Int(index as i64), items.span));
                bind_places(pattern, place, &mut self.window.bound);
            }
            let result = self.view_block(body, env, level);
            env.vars.truncate(size);
            self.window.bound.truncate(bound);
            match result {
                Ok(()) | Err(Stop::Continue) => {}
                Err(Stop::Break) => break,
                Err(stop) => return Err(stop),
            }
        }
        Ok(())
    }

    /// Makes one widget. `name` is where the source names it.
    fn widget(&mut self, name: &'a Expr, args: &'a [Arg], children: Option<&'a Block>, env: &mut Env<'a>, level: &mut Level) -> Eval<'a, ()> {
        let info: &'static WidgetInfo = match &name.kind {
            ExprKind::Name(text) => match find_widget(text) {
                Some(info) => info,
                None => return unsupported(name.span, &format!("`{text}`")),
            },
            _ => return unsupported(name.span, "this widget"),
        };
        if level.depth > MAX_DEPTH {
            return crash(name.span, "widgets are inside each other too deeply; does a view contain itself without end?");
        }
        let mut node = empty_node(0, info.kind);
        let (mut key, mut wire) = (None, None);
        for (i, arg) in args.iter().enumerate() {
            let Some((param, wants)) = info.param(arg.label.as_ref().map(|l| l.text.as_str()), i) else { continue };
            let span = arg.value.span;
            match wants {
                Wants::Bind => wire = Some(Wire::Field(self.place(&arg.value, env)?)),
                Wants::Handler => wire = Some(Wire::Call(self.expr(&arg.value, env)?, span)),
                Wants::Action => {
                    wire = self.describe(&arg.value, env)?;
                    node.enabled = wire.is_some();
                }
                _ => match (param, self.expr(&arg.value, env)?) {
                    ("text", Value::Str(text)) => node.text = text.to_string(),
                    ("hint", Value::Str(text)) => node.hint = text.to_string(),
                    ("selected", Value::Bool(on)) => node.on = on,
                    ("key", value) => key = Some(value),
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
                },
            }
        }
        node.id = level.id(name.span, key.as_ref());
        if let Some(Wire::Field(place)) = &wire {
            let value = self.read(place)?;
            self.fill_field(&mut node, value);
        }
        if let Some(wire) = wire {
            self.window.wires.insert(node.id, wire);
        }
        if let Some(children) = children {
            let mut inside = Level::new(node.id, level.depth + 1);
            self.view_block(children, env, &mut inside)?;
            node.children = inside.nodes;
        }
        level.nodes.push(node);
        Ok(())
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

    /// Works out what `action: books.issue(invoice)` calls, without running it. `None` if it is not allowed now.
    fn describe(&mut self, call: &'a Expr, env: &mut Env<'a>) -> Eval<'a, Option<Wire<'a>>> {
        let ExprKind::Call { function, args, .. } = &call.kind else { return unsupported(call.span, "this action") };
        let (this, name, span) = match &function.kind {
            ExprKind::Name(name) => (env.this.clone(), name, function.span),
            ExprKind::Member { object, name, optional } => (self.receiver(object, *optional, env)?, &name.text, name.span),
            _ => return unsupported(call.span, "this action"),
        };
        let Some(this) = this else { return Ok(None) };
        let Some((id, promised)) = self.target(&this, name, span)? else { return unsupported(call.span, "this action") };
        let values = self.call_args(id, Some(&this), promised, args, env)?;
        if matches!(&this, Value::Entity(e) if e.removed.get()) {
            return Ok(None);
        }
        let info = &self.program.functions[id];
        if let Some((Some(when), _)) = info.action {
            let mut env = Env { vars: Vec::new(), this: Some(this.clone()) };
            for (param, value) in info.decl.params.iter().zip(&values) {
                bind(&mut env, &param.name.text, value.clone());
            }
            if !self.expr(when, &mut env)?.is_true() {
                return Ok(None);
            }
        }
        Ok(Some(Wire::Act(id, this, values, call.span)))
    }
}

/// Notes where each name of a pattern is stored.
fn bind_places<'a>(pattern: &'a Pattern, place: Place<'a>, out: &mut Vec<(&'a str, Place<'a>)>) {
    match &pattern.kind {
        PatternKind::Name(name) => out.push((name, place)),
        PatternKind::Typed { name, .. } => out.push((&name.text, place)),
        PatternKind::Tuple(patterns) | PatternKind::Variant { fields: patterns, .. } => {
            for (i, pattern) in patterns.iter().enumerate() {
                let mut part = place.clone();
                part.steps.push(Step::Field(i));
                bind_places(pattern, part, out);
            }
        }
        PatternKind::Any | PatternKind::Literal(_) => {}
    }
}

/// Reads text as a value of the same type as another one. An empty number is zero.
fn parse_like<'a>(like: &Value<'a>, text: &str) -> Option<Value<'a>> {
    let text = text.trim();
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
        Value::Money(_) => parse_money(number).map(Value::Money),
        Value::Date(_) => parse_date(text).map(Value::Date),
        _ => None,
    }
}
