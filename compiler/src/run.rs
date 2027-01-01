//! Runs a checked program by walking its syntax tree.
//!
//! The checker has already ruled out wrong types, so this code reports only what can go wrong while running.

mod actors;
mod afters;
mod circles;
mod clock;
mod parallel;
mod pipelines;
mod shared;
mod stores;
mod turns;
mod collections;
mod sequences;
mod upgrades;
mod windows;

pub(crate) use actors::ActorEnd;
pub(crate) use pipelines::Pipeline;
pub(crate) use shared::Shared;

use crate::ast::*;
use crate::check::{BI_MAP, DEQUE, GRID, MULTI_MAP, ORDER, RESULT, SORTED_MAP, collection_name, operator_law, overlap, Captures, Global, Program, Target, TypeKindInfo, library};
use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::sources::Sources;
use crate::tasks::{Hub, Scope, Token};
use crate::types::{SIZED, Ty};
use crate::value::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use circles::{Circles, Herd};
pub(crate) use parallel::call_atomic;
use stores::SavedStore;
use windows::Window;

/// How much stack a program may use. The thread has more, for the interpreter's own needs.
const MAX_STACK: usize = 192 * 1024 * 1024;
const MAX_TASK_STACK: usize = 40 * 1024 * 1024;

/// Where output goes. Tasks take turns to write a line.
pub(crate) type Out<'o> = Arc<Mutex<&'o mut (dyn Write + Send)>>;

/// Why normal running stopped.
pub(crate) enum Stop<'a> {
    Return(Value<'a>),
    Break,
    Continue,
    /// A call failed. `try` or `catch` around it deals with this.
    Fail(Value<'a>),
    /// `try` or `fail` is leaving the function with an error.
    Leave(Value<'a>, Span),
    /// The function ends by calling itself, with these values.
    Again(Vec<Value<'a>>),
    /// A bug in the program. Nothing catches it.
    Crash(Box<Diag>),
    /// The task was cancelled. Nothing catches it, but `defer` still runs.
    Cancel,
}

pub(crate) type Eval<'a, T = Value<'a>> = Result<T, Stop<'a>>;

pub(crate) fn crash<'a, T>(span: Span, message: impl Into<String>) -> Eval<'a, T> {
    Err(Stop::Crash(Box::new(Diag::new(span, message))))
}

pub(crate) fn unsupported<'a, T>(span: Span, what: &str) -> Eval<'a, T> {
    crash(span, format!("{what} cannot run yet"))
}

#[derive(Clone, Copy)]
enum Attachment<'a> {
    Computed(&'a Expr),
    /// A computed property of an entity that remembers its value.
    Lazy(&'a Expr),
    Function(usize),
}

/// How an entity's member is read.
#[derive(Clone, Copy)]
enum Part<'a> {
    Field(usize),
    Table(usize),
    /// Every entity of this type whose given field is this one.
    Many(&'a Ty, usize),
    Expose(&'a [Name]),
}

#[derive(Default)]
struct Shape<'a> {
    parts: HashMap<&'a str, Part<'a>>,
    /// The body's fields: type and starting value.
    body: Vec<(&'a Type, Option<&'a Expr>)>,
    rules: Vec<(&'a str, &'a Expr)>,
}

enum Constant<'a> {
    Waiting(&'a Expr),
    Running,
    Done(Value<'a>),
}

/// One change made by an action, so that it can be undone.
enum Change<'a> {
    Field(Rc<Entity<'a>>, usize, Value<'a>),
    Created(Rc<Entity<'a>>, Span),
    /// Store, table and entity.
    Added(Rc<Entity<'a>>, usize, Rc<Entity<'a>>),
    /// Store, table, position and entity.
    Removed(Rc<Entity<'a>>, usize, usize, Rc<Entity<'a>>),
}

/// An action that is running.
struct Mark {
    /// The length of the log when it started.
    start: usize,
    /// Fields whose old values are already in the log.
    saved: HashSet<(usize, usize)>,
    /// How many `after` there were to run when it started.
    afters: usize,
}

/// Something that can be assigned.
#[derive(Clone)]
struct Place<'a> {
    root: Root<'a>,
    steps: Vec<Step<'a>>,
}

#[derive(Clone)]
enum Root<'a> {
    Slot(Slot<'a>),
    Field(Rc<Entity<'a>>, usize),
}

#[derive(Clone)]
enum Step<'a> {
    /// A part of a `data` value, tuple or variant.
    Field(usize),
    Index(Value<'a>, Span),
}

pub(crate) struct Machine<'a, 'o> {
    pub program: &'a Program<'a>,
    pub args: Vec<String>,
    sources: &'a Sources,
    out: Out<'o>,
    pub quiet: bool,
    headers: HashMap<usize, &'a [Param]>,
    variants: HashMap<usize, &'a [Variant]>,
    shapes: HashMap<usize, Shape<'a>>,
    constants: Vec<Constant<'a>>,
    attached: HashMap<&'a Ty, HashMap<&'a str, Attachment<'a>>>,
    /// For each function of a trait, the types that have it.
    implementations: HashMap<*const Function, Vec<(&'a Ty, usize)>>,
    /// The results of each `memo` function.
    memos: HashMap<usize, Memo<'a>>,
    /// For the function or computed property that is about to start, and only then.
    kinds: Kinds<'a>,
    /// The `compare` of each type that writes its own.
    pub orders: HashMap<usize, usize>,
    stores: Vec<Weak<Entity<'a>>>,
    entities: Herd<Entity<'a>>,
    circles: Circles<'a>,
    /// Entities with rules that read other entities, so any change may affect them.
    wide: Vec<Weak<Entity<'a>>>,
    /// Goes up with every change of an entity or a table.
    version: u64,
    /// What the `lazy` properties that are running have read.
    tracing: Vec<Reads<'a>>,
    /// It runs tests, in which `after` runs only if a store asks for it.
    pub is_test: bool,
    afters: afters::Afters<'a>,
    /// While checking a rule: whose rule it is, and whether it has read another entity.
    reading: Option<(*const Entity<'a>, bool)>,
    log: Vec<Change<'a>>,
    marks: Vec<Mark>,
    window: Window<'a>,
    saved: Vec<SavedStore<'a>>,
    foreign: crate::foreign::Foreign,
    /// Why a function that C called stopped. It has to wait until C is done.
    foreign_stop: Option<Stop<'a>>,
    /// The call to C that is running.
    foreign_at: Span,
    /// Shared by all tasks, so that an entity's `id` is never used twice.
    next_id: Arc<AtomicU64>,
    stack_base: usize,
    hub: Arc<Hub>,
    /// Says when to stop.
    token: Arc<Token>,
    /// The most stack that the running code may use.
    max_stack: usize,
    turns: turns::Turns<'a>,
    /// This runs a parallel task, not the program itself.
    is_task: bool,
    /// Inside `defer`, which always runs to its end.
    is_cleaning: bool,
    /// How many more calls and rounds of loops there can be, if the compiler runs this.
    steps: std::cell::Cell<Option<u32>>,
}

fn stack_address() -> usize {
    let here = 0u8;
    std::hint::black_box(&here) as *const u8 as usize
}

fn key(entity: &Rc<Entity>) -> usize {
    Rc::as_ptr(entity) as usize
}

impl<'a, 'o> Machine<'a, 'o> {
    pub fn new(sources: &'a Sources, program: &'a Program<'a>, args: Vec<String>, out: Out<'o>, link: crate::ui::Link) -> Self {
        let mut machine = Machine {
            program,
            args,
            sources,
            out,
            quiet: false,
            headers: HashMap::new(),
            variants: HashMap::new(),
            shapes: HashMap::new(),
            constants: program.constants.iter().map(|value| Constant::Waiting(value)).collect(),
            attached: HashMap::new(),
            implementations: HashMap::new(),
            memos: HashMap::new(),
            kinds: None,
            orders: HashMap::new(),
            stores: Vec::new(),
            entities: Herd::new(),
            circles: Circles::new(),
            wide: Vec::new(),
            reading: None,
            version: 0,
            tracing: Vec::new(),
            is_test: false,
            afters: afters::Afters::default(),
            log: Vec::new(),
            marks: Vec::new(),
            saved: Vec::new(),
            foreign: crate::foreign::Foreign::new(sources.folder.clone()),
            foreign_stop: None,
            foreign_at: Span::new(0, 0),
            next_id: Arc::new(AtomicU64::new(1)),
            stack_base: stack_address(),
            hub: link.hub.clone(),
            max_stack: MAX_STACK,
            turns: turns::Turns::default(),
            window: Window::new(link),
            token: Token::new(None),
            is_task: false,
            is_cleaning: false,
            steps: None.into(),
        };
        for item in sources.modules.iter().flat_map(|m| &m.file.items) {
            machine.declare(item);
        }
        for attached in &program.attached {
            let members = machine.attached.entry(&attached.ty).or_default();
            for computed in &attached.computed {
                members.entry(&computed.name.text).or_insert(if computed.is_lazy { Attachment::Lazy(computed.value) } else { Attachment::Computed(computed.value) });
            }
            for &id in &attached.functions {
                members.entry(&program.functions[id].decl.name.text).or_insert(Attachment::Function(id));
            }
            if let (Some(_), Some(id)) = (attached.ord, attached.ty.id())
                && let Some(&compare) = attached.functions.iter().find(|f| program.functions[**f].decl.name.text == "compare")
            {
                machine.orders.insert(id, compare);
            }
            for id in attached.traits.iter().filter_map(|(ty, _)| ty.id()) {
                let TypeKindInfo::Trait(wanted) = program.types[id].kind else { continue };
                for function in wanted {
                    let same_type = program.attached.iter().filter(|a| a.ty == attached.ty).flat_map(|a| &a.functions);
                    let found = attached.functions.iter().chain(same_type).find(|f| program.functions[**f].decl.name.text == function.name.text);
                    if let Some(&found) = found.or_else(|| program.defaults.get(&function.name.span)) {
                        machine.implementations.entry(function).or_default().push((&attached.ty, found));
                    }
                }
            }
        }
        machine
    }

    /// Forgets everything a test did.
    pub fn reset(&mut self) {
        // This also saves and closes them.
        self.saved.clear();
        self.stores.clear();
        self.entities.clear();
        self.circles = Circles::new();
        self.wide.clear();
        self.log.clear();
        self.marks.clear();
        self.reading = None;
        self.tracing.clear();
        self.afters = afters::Afters::default();
        self.next_id.store(1, Ordering::Relaxed);
    }

    fn type_id(&self, name: &str) -> Option<usize> {
        self.program.type_names.get(name).copied().flatten()
    }

    /// The type that a name at this place stands for, or declares.
    fn type_at(&self, span: Span) -> Option<usize> {
        if let Some(Global::Type(id)) = self.program.globals.get(&span) { Some(*id) } else { None }
    }

    fn declare(&mut self, item: &'a Item) {
        let (name, header, members): (&Name, &'a [Param], &'a [Member]) = match &item.kind {
            ItemKind::Enum { name, variants, .. } => {
                if let Some(id) = self.type_at(name.span) {
                    self.variants.insert(id, variants);
                }
                return;
            }
            ItemKind::Data(decl) => {
                if let Some(id) = self.type_at(decl.name.span) {
                    self.headers.insert(id, &decl.header);
                }
                return;
            }
            ItemKind::Entity(decl) => (&decl.name, &decl.header, &decl.members),
            ItemKind::Store { name, members, .. } => (name, &[], members),
            _ => return,
        };
        let Some(id) = self.type_at(name.span) else { return };
        self.headers.insert(id, header);
        let mut shape = Shape::default();
        for (i, param) in header.iter().enumerate() {
            shape.parts.insert(&param.name.text, Part::Field(i));
        }
        let mut tables = 0;
        for member in members {
            match &member.kind {
                MemberKind::Field { ty, name, value, .. } => {
                    shape.parts.insert(&name.text, Part::Field(header.len() + shape.body.len()));
                    shape.body.push((ty, value.as_ref()));
                }
                MemberKind::Rule { text, condition } => shape.rules.push((text, condition)),
                MemberKind::Table { name, .. } => {
                    shape.parts.insert(&name.text, Part::Table(tables));
                    tables += 1;
                }
                MemberKind::Many { ty, name, by } => {
                    if let Some(target) = self.program.notes.get(&ty.span)
                        && let Some(target_id) = target.id()
                        && let TypeKindInfo::Entity(info) = &self.program.types[target_id].kind
                        && let Some(field) = info.fields.iter().position(|f| f.name == by.text)
                    {
                        shape.parts.insert(&name.text, Part::Many(target, field));
                    }
                }
                MemberKind::Expose(paths) => {
                    for path in paths {
                        shape.parts.insert(&path[path.len() - 1].text, Part::Expose(path));
                    }
                }
                _ => {}
            }
        }
        self.shapes.insert(id, shape);
    }

    pub fn show(&self, value: &Value<'a>) -> String {
        show(self.program, value, false)
    }

    pub fn write(&mut self, text: &str, span: Span) -> Eval<'a> {
        if !self.quiet
            && let Err(error) = writeln!(self.out.lock().unwrap_or_else(|e| e.into_inner()), "{text}")
        {
            return crash(span, format!("cannot write the output: {error}"));
        }
        Ok(Value::Void)
    }

    /// One of the built-in errors, which each hold a message.
    pub fn failure<T>(&self, name: &str, message: impl Into<Arc<str>>) -> Eval<'a, T> {
        let id = self.type_id(name).expect("a built-in type");
        Err(Stop::Fail(Value::Data(id, parts(vec![Value::text(message)]))))
    }

    // ------------------------------------------------------------ Statements

    /// Runs the entry file's statements.
    pub fn entry(&mut self, file: &'a File) -> Eval<'a, ()> {
        let program = self.program;
        let statements = file.items.iter().filter_map(|item| match &item.kind {
            // The compiler has checked these.
            ItemKind::Stmt(stmt) if program.asserts.iter().any(|s| s.span == stmt.span) => None,
            ItemKind::Stmt(stmt) => Some(stmt),
            _ => None,
        });
        self.stmts(statements, &mut Env::default()).map(|_| ())
    }

    /// Runs a block. Its value is that of its last statement.
    pub fn block(&mut self, block: &'a Block, env: &mut Env<'a>) -> Eval<'a> {
        self.stmts(block.stmts.iter(), env)
    }

    fn stmts(&mut self, stmts: impl Iterator<Item = &'a Stmt>, env: &mut Env<'a>) -> Eval<'a> {
        let size = env.vars.len();
        // Each runs with the names that existed where it was written.
        let mut deferred: Vec<(&'a Body, usize)> = Vec::new();
        let mut result = Ok(Value::Void);
        for stmt in stmts {
            result = match &stmt.kind {
                StmtKind::Defer(body) => {
                    deferred.push((body, env.vars.len()));
                    Ok(Value::Void)
                }
                StmtKind::Use { name, value, close } => self.expr(value, env).map(|value| {
                    bind(env, &name.text, value);
                    deferred.push((close, env.vars.len()));
                    Value::Void
                }),
                _ => self.stmt(stmt, env),
            };
            if result.is_err() {
                break;
            }
        }
        for (body, names) in deferred.into_iter().rev() {
            if matches!(result, Err(Stop::Crash(_))) {
                break;
            }
            env.vars.truncate(names);
            let was_cleaning = std::mem::replace(&mut self.is_cleaning, true);
            let done = match body {
                Body::Block(block) => self.block(block, env),
                Body::Expr(value) => self.expr(value, env),
            };
            self.is_cleaning = was_cleaning;
            if let Err(stop) = done {
                result = Err(stop);
            }
        }
        env.vars.truncate(size);
        result
    }

    fn stmt(&mut self, stmt: &'a Stmt, env: &mut Env<'a>) -> Eval<'a> {
        match &stmt.kind {
            StmtKind::Expr(value) => return self.expr(value, env),
            StmtKind::Declare { ty, names, value, .. } => {
                let value = match (value, ty) {
                    (Some(value), _) => self.expr(value, env)?,
                    (None, Some(ty)) => self.default_value(ty)?,
                    (None, None) => return unsupported(stmt.span, "this declaration"),
                };
                match (names.as_slice(), value) {
                    ([name], value) => bind(env, &name.text, value),
                    (names, Value::Tuple(parts)) => {
                        for (name, part) in names.iter().zip(parts.iter()) {
                            bind(env, &name.text, part.clone());
                        }
                    }
                    _ => return unsupported(stmt.span, "this declaration"),
                }
            }
            StmtKind::Assign { place, op, value } => self.assign(place, *op, value, stmt.span, env)?,
            StmtKind::For { variable, pattern, items, body } => self.for_loop(*variable, pattern, items, body, env)?,
            StmtKind::ParallelFor { items, at_once, work } => self.parallel_for(items, at_once.as_ref(), work, env)?,
            StmtKind::While { name, condition, body } => {
                let size = env.vars.len();
                while self.holds(name, condition, env)? {
                    self.go_on()?;
                    let result = self.block(body, env);
                    env.vars.truncate(size);
                    match result {
                        Ok(_) | Err(Stop::Continue) => {}
                        Err(Stop::Break) => break,
                        Err(stop) => return Err(stop),
                    }
                }
            }
            // `stmts` does these.
            StmtKind::Defer(_) | StmtKind::Use { .. } => {}
            StmtKind::Assert { value, fails: None } => self.assert(value, env)?,
            StmtKind::Assert { value, fails: Some(wanted) } => {
                let result = self.expr(value, env);
                let expected = |m: &Self| m.program.notes.get(&wanted.span).map_or("an error".into(), |t| m.type_name(t));
                match result {
                    Err(Stop::Fail(error)) if self.program.notes.get(&wanted.span).is_some_and(|t| error.has_type(t)) => {}
                    Err(Stop::Fail(error)) => {
                        let message = format!("this was expected to fail with `{}`", expected(self));
                        let help = format!("it failed with {}", self.show(&error));
                        return Err(Stop::Crash(Box::new(Diag::new(value.span, message).help(help))));
                    }
                    Err(stop) => return Err(stop),
                    Ok(_) => {
                        let message = format!("this was expected to fail with `{}`, but it did not fail", expected(self));
                        return crash(value.span, message);
                    }
                }
            }
            StmtKind::Scope { name, body } => {
                self.scope(name, body, name.span, env)?;
            }
            StmtKind::Widget { .. } => return unsupported(stmt.span, "a widget here"),
        }
        Ok(Value::Void)
    }

    /// Whether the block after a condition runs. With a name, that is when there is a value, which then gets the name.
    fn holds(&mut self, name: &'a Option<Name>, condition: &'a Expr, env: &mut Env<'a>) -> Eval<'a, bool> {
        let value = self.expr(condition, env)?;
        let Some(name) = name else { return Ok(value.is_true()) };
        let is_present = !matches!(value, Value::None);
        if is_present {
            bind(env, &name.text, value);
        }
        Ok(is_present)
    }

    /// `+`, `-` or `*` for one of the program's own types.
    fn own_operator(&mut self, op: BinaryOp, a: Value<'a>, b: Value<'a>, span: Span) -> Eval<'a> {
        let law = operator_law(op).and_then(|(group, _, name)| library(group, name));
        let Some(function) = law else { return unsupported(span, "this calculation") };
        let id = self.implementation(function, &a, span)?;
        self.call_declared(id, Some(a), vec![b], span)
    }

    /// `==`, `<` and so on.
    fn compare_values(&mut self, op: BinaryOp, a: &Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a, bool> {
        let has_parts = matches!(a, Value::Tuple(_) | Value::Data(..) | Value::Enum(..) | Value::Distinct(..));
        if !has_parts || matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
            return Ok(compare(op, a, b));
        }
        let order = self.order_of(a, b, span)?;
        Ok(match op {
            BinaryOp::Less => order.is_lt(),
            BinaryOp::LessEqual => order.is_le(),
            BinaryOp::Greater => order.is_gt(),
            _ => order.is_ge(),
        })
    }

    fn type_name(&self, ty: &Ty) -> String {
        if let Some(id) = ty.id() { self.program.types[id].name.clone() } else { "a value".into() }
    }

    fn default_value(&mut self, ty: &Type) -> Eval<'a> {
        match self.program.notes.get(&ty.span).and_then(Value::default_of) {
            Some(value) => Ok(value),
            None => unsupported(ty.span, "a value of this type"),
        }
    }

    fn assert(&mut self, value: &'a Expr, env: &mut Env<'a>) -> Eval<'a, ()> {
        use BinaryOp::*;
        if let ExprKind::Binary { op: op @ (Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual), left, right } = &value.kind {
            let (a, b) = (self.expr(left, env)?, self.expr(right, env)?);
            if self.compare_values(*op, &a, &b, value.span)? {
                return Ok(());
            }
            let help = format!("the left side is {}, and the right side is {}", show(self.program, &a, true), show(self.program, &b, true));
            return Err(Stop::Crash(Box::new(Diag::new(value.span, "this is not true").help(help))));
        }
        if self.expr(value, env)?.is_true() { Ok(()) } else { crash(value.span, "this is not true") }
    }

    fn for_loop(&mut self, variable: bool, pattern: &'a Pattern, items: &'a Expr, body: &'a Block, env: &mut Env<'a>) -> Eval<'a, ()> {
        let mut place = if variable { Some(self.place(items, env)?) } else { None };
        let list = match &place {
            Some(place) => self.read(place)?,
            None => self.expr(items, env)?,
        };
        let list = match list {
            Value::List(list) => Items::List(list),
            Value::Range(range) => Items::Range(range),
            // Changes to it during the loop do not matter to the loop.
            Value::Buffer(buffer) => Items::List(buffer.items.borrow().clone()),
            Value::Set(set) => Items::List(parts(set.keys().cloned().collect())),
            Value::Ordered(kind, items) => Items::List(parts(in_order(kind, &items))),
            Value::Pipeline(pipeline) => return self.for_pipeline(&pipeline, pattern, body, items.span, env),
            other @ Value::Receiver(_) => return self.for_received(&other, pattern, body, items.span, env),
            other => return self.for_sequence(&other, pattern, body, items.span, env),
        };
        let mut next = 0;
        while let Some(item) = list.get(next) {
            let index = next;
            next += 1;
            self.go_on()?;
            let size = env.vars.len();
            self.matches(pattern, &item, env)?;
            let result = self.block(body, env);
            if let Some(place) = &mut place
                && !matches!(result, Err(Stop::Crash(_)))
            {
                let changed = rebuild(pattern, &item, &mut env.vars[size..].iter());
                if changed != item {
                    place.steps.push(Step::Index(Value::Int(index as i64), items.span));
                    self.update(place, &mut |current| {
                        *current = changed.clone();
                        Ok(())
                    })?;
                    place.steps.pop();
                }
            }
            env.vars.truncate(size);
            match result {
                Ok(_) | Err(Stop::Continue) => {}
                Err(Stop::Break) => break,
                Err(stop) => return Err(stop),
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ Assignment

    fn assign(&mut self, place: &'a Expr, op: AssignOp, value: &'a Expr, span: Span, env: &mut Env<'a>) -> Eval<'a, ()> {
        if matches!(&place.kind, ExprKind::Name(name) if name == "_") {
            self.expr(value, env)?;
            return Ok(());
        }
        if op == AssignOp::Set && self.changes_itself(place, value, env)? {
            return Ok(());
        }
        let place = self.place(place, env)?;
        // The value comes first, so that `total += f()` sees what `f` did to `total`.
        let new = self.expr(value, env)?;
        let op = match op {
            AssignOp::Set => {
                return self.update(&place, &mut |current| {
                    *current = new.clone();
                    Ok(())
                });
            }
            AssignOp::Add => BinaryOp::Add,
            AssignOp::Sub => BinaryOp::Sub,
            AssignOp::Mul => BinaryOp::Mul,
            AssignOp::Div => BinaryOp::Div,
        };
        {
            // Only looked at here: a list that something else still holds would be copied below.
            let old = self.read(&place)?;
            if matches!(old, Value::Ordered(..) | Value::Data(..) | Value::Enum(..) | Value::Distinct(..)) {
                let joined = if let Value::Ordered(..) = old { self.join_sets(op, old, &new, span)? } else { self.own_operator(op, old, new, span)? };
                return self.update(&place, &mut |current| {
                    *current = joined.clone();
                    Ok(())
                });
            }
        }
        self.update(&place, &mut |current| {
            let old = std::mem::replace(current, Value::Void);
            *current = arithmetic(op, old, &new, span)?;
            Ok(())
        })
    }

    /// Does `m = m.remove(key)` and the like without copying `m`, by taking it out of the variable first. Returns whether it
    /// did. Only for what cannot fail or run other code, because the variable holds nothing meanwhile.
    fn changes_itself(&mut self, place: &'a Expr, value: &'a Expr, env: &mut Env<'a>) -> Eval<'a, bool> {
        let (ExprKind::Name(own), ExprKind::Call { function, args, .. }) = (&place.kind, &value.kind) else { return Ok(false) };
        let ExprKind::Member { object, name, optional: false } = &function.kind else { return Ok(false) };
        if name.text != "remove"
            || !matches!(&object.kind, ExprKind::Name(n) if n == own)
            || self.program.targets.contains_key(&name.span)
            || !args.iter().all(|arg| arg.label.is_none() && is_calm(&arg.value))
        {
            return Ok(false);
        }
        let place = self.place(place, env)?;
        let fits = matches!(self.read(&place)?, Value::Map(_) | Value::Set(_));
        if !fits {
            return Ok(false);
        }
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.expr(&arg.value, env)?);
        }
        let mut held = Value::Void;
        self.update(&place, &mut |current| {
            held = std::mem::replace(current, Value::Void);
            Ok(())
        })?;
        let mut new = self.call_library(group_of(&held), &name.text, held, values, None, value.span)?;
        self.update(&place, &mut |current| {
            *current = std::mem::replace(&mut new, Value::Void);
            Ok(())
        })?;
        Ok(true)
    }

    fn place(&mut self, expr: &'a Expr, env: &mut Env<'a>) -> Eval<'a, Place<'a>> {
        let whole = |root| Place { root, steps: Vec::new() };
        let value = |value: Value<'a>| Place { root: Root::Slot(Slot::new(value.into())), steps: Vec::new() };
        match &expr.kind {
            ExprKind::Name(name) => {
                if let Some((_, place)) = self.window.bound.iter().rev().find(|(n, _)| n == name) {
                    return Ok(place.clone());
                }
                if let Some(slot) = local(env, name) {
                    return Ok(whole(Root::Slot(slot.clone())));
                }
                if let Some(Value::Entity(entity)) = &env.this
                    && let Some(Part::Field(field)) = self.part(entity, name)
                {
                    return Ok(whole(Root::Field(entity.clone(), field)));
                }
            }
            ExprKind::Member { object, name, .. } => {
                let mut place = self.place(object, env)?;
                match self.read(&place)? {
                    Value::Entity(entity) => {
                        if let Some(Part::Field(field)) = self.part(&entity, &name.text) {
                            return Ok(whole(Root::Field(entity, field)));
                        }
                        let found = self.member(&Value::Entity(entity), &name.text, name.span, true)?;
                        return found.map(value).map_or_else(|| unsupported(name.span, "this"), Ok);
                    }
                    Value::Data(id, fields) => {
                        if let Some(field) = self.data_field(id, &name.text) {
                            place.steps.push(Step::Field(field));
                            return Ok(place);
                        }
                        let found = self.member(&Value::Data(id, fields), &name.text, name.span, true)?;
                        return found.map(value).map_or_else(|| unsupported(name.span, "this"), Ok);
                    }
                    _ => {}
                }
            }
            ExprKind::Index { object, index } => {
                let mut place = self.place(object, env)?;
                let at = self.expr(index, env)?;
                place.steps.push(Step::Index(at, index.span));
                return Ok(place);
            }
            _ => {}
        }
        Ok(value(self.expr(expr, env)?))
    }

    fn read(&mut self, place: &Place<'a>) -> Eval<'a> {
        let mut value = match &place.root {
            Root::Slot(slot) => slot.borrow().clone(),
            Root::Field(entity, field) => entity.fields.borrow()[*field].clone(),
        };
        for step in &place.steps {
            value = match (value, step) {
                (Value::Data(_, fields) | Value::Tuple(fields) | Value::Enum(_, _, fields), Step::Field(i)) => fields[*i].clone(),
                (value, Step::Index(at, span)) => match self.index(&value, at, *span)? {
                    Value::None => return crash(*span, "the map has no such key"),
                    value => value,
                },
                (value, _) => value,
            };
        }
        Ok(value)
    }

    fn update(&mut self, place: &Place<'a>, change: &mut dyn FnMut(&mut Value<'a>) -> Eval<'a, ()>) -> Eval<'a, ()> {
        // The value is moved out while it changes, so that a list nobody else holds changes in place.
        match &place.root {
            Root::Slot(slot) => {
                let mut value = slot.replace(Value::Void);
                let result = walk(self, &mut value, &place.steps, change);
                slot.replace(value);
                result
            }
            Root::Field(entity, field) => {
                self.save(entity, *field);
                let mut value = std::mem::replace(&mut entity.fields.borrow_mut()[*field], Value::Void);
                let result = walk(self, &mut value, &place.steps, change);
                entity.fields.borrow_mut()[*field] = value;
                self.changed(entity);
                result
            }
        }
    }

    // ------------------------------------------------------------ Expressions

    pub fn expr(&mut self, expr: &'a Expr, env: &mut Env<'a>) -> Eval<'a> {
        let span = expr.span;
        Ok(match &expr.kind {
            ExprKind::Int(text) => self.number(text, false, span, env)?,
            ExprKind::Float(text) => match self.program.notes.get(&span) {
                Some(Ty::Decimal) => Decimal::parse(text).map_or_else(|| crash(span, "this number is too large"), |n| Ok(Value::Decimal(n)))?,
                _ => Value::Float(text.parse().unwrap_or(f64::INFINITY)),
            },
            ExprKind::Char(c) => Value::Char(*c),
            ExprKind::Bool(b) => Value::Bool(*b),
            ExprKind::None => Value::None,
            ExprKind::Str(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        StrPart::Text(text) => out.push_str(text),
                        StrPart::Expr(value) => {
                            let value = self.expr(value, env)?;
                            out.push_str(&self.show(&value));
                        }
                    }
                }
                Value::text(out)
            }
            ExprKind::SelfValue => match &env.this {
                Some(this) => this.clone(),
                None => return unsupported(span, "`self` here"),
            },
            ExprKind::Name(name) => self.name(name, span, env)?,
            ExprKind::Variant(name) => self.variant(span, name, &[], env)?,
            ExprKind::Member { .. } | ExprKind::Index { .. } | ExprKind::Call { .. } => {
                self.chain(expr, env)?.unwrap_or(Value::None)
            }
            ExprKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.expr(item, env)?);
                }
                match self.program.notes.get(&span).map(Ty::present) {
                    Some(Ty::Set(_)) => Value::set(out),
                    Some(Ty::Generic(id, _) | Ty::Named(id)) => self.collection(*id, out, span)?,
                    _ => Value::list(out),
                }
            }
            ExprKind::Range { start: Some(start), end: Some(end), inclusive } => {
                let (Value::Int(start), Value::Int(end)) = (self.expr(start, env)?, self.expr(end, env)?) else {
                    return unsupported(span, "this range");
                };
                Value::Range(Arc::new(Range::new(start.into(), i128::from(end) + i128::from(*inclusive))))
            }
            ExprKind::Range { .. } => return unsupported(span, "a range without an end"),
            ExprKind::Map(entries) if matches!(self.program.notes.get(&span).map(Ty::present), Some(Ty::Generic(MULTI_MAP, _))) => {
                // The same key can come more than once.
                let mut out = Vec::new();
                for (key, value) in entries {
                    let key = self.expr(key, env)?;
                    out.push(Value::Entry(Arc::new((key, self.expr(value, env)?))));
                }
                stored_as(MULTI_MAP, out)
            }
            ExprKind::Map(entries) => {
                let mut map = Table::default();
                for (key, value) in entries {
                    let key = self.expr(key, env)?;
                    map.set(key, self.expr(value, env)?);
                }
                match self.program.notes.get(&span).map(Ty::present) {
                    Some(Ty::Generic(kind @ (SORTED_MAP | BI_MAP), _)) => self.converted(*kind, Value::Map(Arc::new(map)), span)?,
                    _ => Value::Map(Arc::new(map)),
                }
            }
            ExprKind::Tuple(items) => {
                let mut out = Vec::with_capacity(items.len());
                for part in items {
                    out.push(self.expr(part, env)?);
                }
                Value::Tuple(parts(out))
            }
            ExprKind::With { object, fields } => {
                let Value::Data(id, mut values) = self.expr(object, env)? else { return unsupported(span, "this `with`") };
                for (path, value) in fields {
                    let value = self.expr(value, env)?;
                    self.set_field(id, &mut values, path, value, span)?;
                }
                let made = Value::Data(id, values);
                if !self.program.data_rules.is_empty() {
                    // The innermost ones first.
                    for (path, _) in fields {
                        let mut inside = vec![made.clone()];
                        for name in &path[..path.len() - 1] {
                            let Some(Value::Data(id, parts)) = inside.last() else { break };
                            let Some(i) = self.data_field(*id, &name.text) else { break };
                            inside.push(parts[i].clone());
                        }
                        for value in inside.iter().skip(1).rev() {
                            self.must_keep_rules(value)?;
                        }
                    }
                    self.must_keep_rules(&made)?;
                }
                made
            }
            ExprKind::Unary { op: UnaryOp::Not, value } => Value::Bool(!self.expr(value, env)?.is_true()),
            ExprKind::Unary { op: UnaryOp::Negate, value } => {
                if let ExprKind::Int(text) = &value.kind {
                    return self.number(text, true, span, env);
                }
                match self.expr(value, env)? {
                    Value::Float(n) => Value::Float(-n),
                    Value::Int(n) => arithmetic(BinaryOp::Sub, Value::Int(0), &Value::Int(n), span)?,
                    Value::Sized(name, n) => arithmetic(BinaryOp::Sub, Value::Sized(name, 0), &Value::Sized(name, n), span)?,
                    Value::Decimal(n) => n.negate().map_or_else(|| crash(span, TOO_MANY_DIGITS), |n| Ok(Value::Decimal(n)))?,
                    _ => return unsupported(span, "this `-`"),
                }
            }
            ExprKind::Binary { op, left, right } => {
                use BinaryOp::*;
                let a = self.expr(left, env)?;
                match op {
                    And => Value::Bool(a.is_true() && self.expr(right, env)?.is_true()),
                    Or => Value::Bool(a.is_true() || self.expr(right, env)?.is_true()),
                    Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual => {
                        let b = self.expr(right, env)?;
                        Value::Bool(self.compare_values(*op, &a, &b, span)?)
                    }
                    _ => {
                        let b = self.expr(right, env)?;
                        match (&a, &b) {
                            (Value::Ordered(..), Value::Ordered(..)) => self.join_sets(*op, a, &b, span)?,
                            (Value::Data(..) | Value::Enum(..) | Value::Distinct(..), _) => self.own_operator(*op, a, b, span)?,
                            _ => arithmetic(*op, a, &b, span)?,
                        }
                    }
                }
            }
            ExprKind::Try(value) => match self.expr(value, env) {
                Err(Stop::Fail(error)) => return Err(Stop::Leave(error, span)),
                result => result?,
            },
            ExprKind::Fallback { value, fallback } => match self.expr(value, env)? {
                Value::None => self.expr(fallback, env)?,
                value => value,
            },
            ExprKind::Catch { value, fallback } => match self.expr(value, env) {
                Err(Stop::Fail(_)) => self.expr(fallback, env)?,
                result => result?,
            },
            ExprKind::CatchBlock { value, error, body } => match self.expr(value, env) {
                Err(Stop::Fail(found)) => {
                    let size = env.vars.len();
                    bind(env, &error.text, found);
                    let result = self.block(body, env);
                    env.vars.truncate(size);
                    result?
                }
                result => result?,
            },
            ExprKind::Closure { params, body, .. } => self.closure(params, body, self.program.captures.get(&span), env.clone()),
            ExprKind::If { name, condition, then, otherwise } => {
                let size = env.vars.len();
                if self.holds(name, condition, env)? {
                    let result = self.block(then, env);
                    env.vars.truncate(size);
                    result?
                } else if let Some(otherwise) = otherwise {
                    self.expr(otherwise, env)?
                } else {
                    Value::Void
                }
            }
            ExprKind::Match { value, arms } => {
                let value = self.expr(value, env)?;
                for arm in arms {
                    let size = env.vars.len();
                    let result = if self.arm_fits(arm, &value, env)? { Some(self.expr(&arm.body, env)) } else { None };
                    env.vars.truncate(size);
                    if let Some(result) = result {
                        return result;
                    }
                }
                return crash(span, "no case matches; this is a bug in Invar");
            }
            ExprKind::Parallel(works) => self.parallel(works, span, env)?,
            ExprKind::Block(block) | ExprKind::Unsafe(block) => self.block(block, env)?,
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.expr(value, env)?,
                    None => Value::Void,
                };
                return Err(Stop::Return(value));
            }
            ExprKind::Fail(value) => return Err(Stop::Leave(self.expr(value, env)?, span)),
            ExprKind::Break => return Err(Stop::Break),
            ExprKind::Continue => return Err(Stop::Continue),
        })
    }

    fn number(&self, text: &str, negative: bool, span: Span, env: &Env<'a>) -> Eval<'a> {
        let whole = || text.parse::<i128>().ok().map(|n| if negative { -n } else { n });
        let noted = self.program.notes.get(&span);
        let is_open = matches!(noted, Some(Ty::Param(_)));
        let value = match noted.and_then(|ty| kind_of(ty, env)) {
            // Beside another value, which has the type. `alike` turns it into that.
            None if is_open => whole().and_then(|n| n.try_into().ok()).map(Value::Int),
            Some(Ty::Int) => whole().and_then(|n| n.try_into().ok()).map(Value::Int),
            Some(Ty::Sized(name)) => whole().filter(|n| { let (low, high) = sized_range(name); (low..=high).contains(n) }).map(|n| Value::Sized(name, n)),
            Some(Ty::Float) => text.parse::<f64>().ok().map(|n| Value::Float(if negative { -n } else { n })),
            Some(Ty::Decimal) => whole().map(|n| Value::Decimal(Decimal::whole(n))),
            _ => return unsupported(span, "this code"),
        };
        value.map_or_else(|| crash(span, "this number does not fit in its type"), Ok)
    }

    fn name(&mut self, name: &'a str, span: Span, env: &mut Env<'a>) -> Eval<'a> {
        match self.program.globals.get(&span) {
            Some(Global::Constant(id)) => return self.constant(*id, name, span),
            Some(Global::Function(id)) => return Ok(Value::Func(Rc::new(Func::Declared(*id, None)))),
            Some(Global::Own) => {
                let this = env.this.clone().unwrap_or(Value::Void);
                return self.member_at(&this, name, span, true, env)?.map_or_else(|| unsupported(span, &format!("`{name}`")), Ok);
            }
            _ => {}
        }
        if let Some(slot) = local(env, name) {
            return Ok(slot.borrow().clone());
        }
        if let Some(this) = env.this.clone()
            && let Some(value) = self.member_at(&this, name, span, false, env)?
        {
            return Ok(value);
        }
        match library("Global", name) {
            Some(f) => Ok(Value::Func(Rc::new(Func::Library("Global", f, Value::Void, self.program.notes.get(&span))))),
            None => unsupported(span, &format!("`{name}`")),
        }
    }

    fn constant(&mut self, id: usize, name: &str, span: Span) -> Eval<'a> {
        let value = match &self.constants[id] {
            Constant::Done(value) => return Ok(value.clone()),
            Constant::Waiting(value) => *value,
            Constant::Running => return crash(span, format!("the constant `{name}` needs its own value")),
        };
        self.constants[id] = Constant::Running;
        let result = match self.expr(value, &mut Env::default()) {
            Ok(found) if self.is_task && any_inside(&found, &mut |v| matches!(v, Value::Mutex(_) | Value::Actor(_) | Value::Shared(_) | Value::Atomic(_) | Value::Buffer(_))) => {
                // Each task has constants of its own, so this would not be the one that others see.
                crash(span, format!("the constant `{name}` holds something that can change, so a parallel task cannot use it; pass what the task needs instead"))
            }
            Ok(found) if self.is_task && any_entity(&found, &mut |_| true) => {
                crash(span, format!("the constant `{name}` holds an entity, so a parallel task cannot use it"))
            }
            result => result,
        };
        if result.is_err() {
            // A cancelled scope ends, but the code around it may go on and need the constant.
            self.constants[id] = Constant::Waiting(value);
        }
        let value = result?;
        self.constants[id] = Constant::Done(value.clone());
        Ok(value)
    }

    // ------------------------------------------------------------ Matching

    /// Whether a value fits a pattern. Adds the pattern's names either way; the caller removes them.
    fn matches(&mut self, pattern: &'a Pattern, value: &Value<'a>, env: &mut Env<'a>) -> Eval<'a, bool> {
        Ok(match &pattern.kind {
            PatternKind::Any => true,
            PatternKind::Name(name) => {
                bind(env, name, value.clone());
                true
            }
            PatternKind::Tuple(patterns) => {
                let Value::Tuple(parts) = value else { return Ok(false) };
                self.match_all(patterns, parts, env)?
            }
            PatternKind::Literal(literal) => self.expr(literal, env)? == *value,
            PatternKind::Range { start, end, inclusive } => {
                let (start, end) = (self.expr(start, env)?, self.expr(end, env)?);
                let last = if *inclusive { BinaryOp::LessEqual } else { BinaryOp::Less };
                compare(BinaryOp::LessEqual, &start, value) && compare(last, value, &end)
            }
            PatternKind::Data { ty, fields } => {
                let Value::Data(id, parts) = value else { return Ok(false) };
                self.program.notes.get(&ty.span).and_then(Ty::id) == Some(*id) && self.match_all(fields, parts, env)?
            }
            PatternKind::List { before, rest, after } => {
                let Value::List(items) = value else { return Ok(false) };
                let fixed = before.len() + after.len();
                if items.len() < fixed || (rest.is_none() && items.len() > fixed) {
                    return Ok(false);
                }
                let tail = items.len() - after.len();
                if let Some(Rest { name: Some(name), .. }) = rest {
                    bind(env, &name.text, Value::list(items[before.len()..tail].to_vec()));
                }
                self.match_all(before, items, env)? && self.match_all(after, &items[tail..], env)?
            }
            PatternKind::Typed { ty, name } => {
                bind(env, &name.text, value.clone());
                match (value, self.program.notes.get(&ty.span)) {
                    (Value::None, _) => false,
                    // Only errors are told apart by type, and those are `data` or enums.
                    (Value::Data(id, _) | Value::Enum(id, ..), Some(Ty::Named(wanted) | Ty::Generic(wanted, _))) => {
                        id == wanted || matches!(self.program.types[*wanted].kind, TypeKindInfo::Trait(_))
                    }
                    (_, Some(Ty::Named(wanted) | Ty::Generic(wanted, _))) => {
                        !matches!(self.program.types[*wanted].kind, TypeKindInfo::Data(_) | TypeKindInfo::Enum(_))
                    }
                    _ => true,
                }
            }
            PatternKind::Variant { name, fields, .. } => {
                let Value::Enum(id, variant, parts) = value else { return Ok(false) };
                let TypeKindInfo::Enum(all) = &self.program.types[*id].kind else { return Ok(false) };
                all[*variant].0 == name.text && self.match_all(fields, parts, env)?
            }
        })
    }

    fn arm_fits(&mut self, arm: &'a Arm, value: &Value<'a>, env: &mut Env<'a>) -> Eval<'a, bool> {
        Ok(self.matches(&arm.pattern, value, env)?
            && match &arm.guard {
                Some(guard) => self.expr(guard, env)?.is_true(),
                None => true,
            })
    }

    fn match_all(&mut self, patterns: &'a [Pattern], values: &[Value<'a>], env: &mut Env<'a>) -> Eval<'a, bool> {
        for (pattern, value) in patterns.iter().zip(values) {
            if !self.matches(pattern, value, env)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // ------------------------------------------------------------ Members

    /// Changes a field of a `data` value, or one inside it.
    fn set_field(&self, id: usize, values: &mut Arc<Parts<'a>>, path: &[Name], value: Value<'a>, span: Span) -> Eval<'a, ()> {
        let Some(field) = self.data_field(id, &path[0].text) else { return unsupported(span, "this `with`") };
        let place = &mut Arc::make_mut(values)[field];
        match (&path[1..], place) {
            ([], place) => *place = value,
            (rest, Value::Data(id, values)) => self.set_field(*id, values, rest, value, span)?,
            _ => return unsupported(span, "this `with`"),
        }
        Ok(())
    }

    fn data_field(&self, id: usize, name: &str) -> Option<usize> {
        match &self.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields.iter().position(|f| f.name == name),
            _ => None,
        }
    }

    fn part(&self, entity: &Entity<'a>, name: &str) -> Option<Part<'a>> {
        if let Some(shape) = self.shapes.get(&entity.ty) {
            return shape.parts.get(name).copied();
        }
        // An entity of an older version, in an upgrade step.
        let TypeKindInfo::Entity(info) = &self.program.types[entity.ty].kind else { return None };
        info.fields.iter().position(|f| f.name == name).map(Part::Field)
    }

    /// A field, computed property or function of a value. `library` includes what the library adds to its type.
    fn member(&mut self, value: &Value<'a>, name: &str, span: Span, with_library: bool) -> Eval<'a, Option<Value<'a>>> {
        match value {
            Value::Data(id, fields) => {
                if let Some(field) = self.data_field(*id, name) {
                    return Ok(Some(fields[field].clone()));
                }
            }
            Value::Distinct(_, inner) if name == "value" => return Ok(Some((**inner).clone())),
            Value::Entry(entry) if name == "key" => return Ok(Some(entry.0.clone())),
            Value::Entry(entry) if name == "value" => return Ok(Some(entry.1.clone())),
            Value::Entity(entity) => {
                if let Some(found) = self.entity_member(entity, name, span)? {
                    return Ok(Some(found));
                }
            }
            _ => {}
        }
        match self.program.targets.get(&span) {
            Some(Target::Attached(ty)) => match self.attached.get(ty).and_then(|m| m.get(name)).copied() {
                Some(Attachment::Computed(body)) => return self.computed(body, value, span).map(Some),
                Some(Attachment::Lazy(body)) => return self.lazy(body, value, span).map(Some),
                Some(Attachment::Function(id)) => {
                    return Ok(Some(Value::Func(Rc::new(Func::Declared(id, Some(value.clone()))))));
                }
                None => {}
            },
            Some(Target::Trait(function)) => {
                let id = self.implementation(function, value, span)?;
                return Ok(Some(Value::Func(Rc::new(Func::Declared(id, Some(value.clone()))))));
            }
            _ => {}
        }
        if !with_library {
            return Ok(None);
        }
        // The program's own types get these from `Iterate`.
        let group = Some(group_of(value)).filter(|g| !g.is_empty()).unwrap_or("Iterate");
        let Some(function) = library(group, name) else { return Ok(None) };
        let ty = self.program.notes.get(&span);
        if crate::check::has_attribute(function, "property") {
            return self.call_library(group, name, value.clone(), Vec::new(), ty, span).map(Some);
        }
        Ok(Some(Value::Func(Rc::new(Func::Library(group, function, value.clone(), ty)))))
    }

    /// Runs a computed property. These can call each other without end, so they count as calls.
    fn computed(&mut self, body: &'a Expr, this: &Value<'a>, span: Span) -> Eval<'a> {
        let kinds = self.kinds.take();
        self.guard_stack(span)?;
        self.expr(body, &mut Env { vars: Vec::new(), this: Some(this.clone()), kinds })
    }

    /// Notes that an entity changed, or the tables of a store.
    fn changed(&mut self, entity: &Entity<'a>) {
        entity.version.set(entity.version.get() + 1);
        self.version += 1;
    }

    fn count_stores(&self) -> usize {
        self.stores.iter().filter_map(Weak::upgrade).filter(|s| !s.is_gone()).count()
    }

    /// A `lazy` property. It runs again only if something that it read has changed.
    fn lazy(&mut self, body: &'a Expr, this: &Value<'a>, span: Span) -> Eval<'a> {
        let Value::Entity(entity) = this else { return self.computed(body, this, span) };
        let code = std::ptr::from_ref(body) as usize;
        let known = entity.lazy.borrow().iter().find(|r| r.code == code).map(|r| (r.value.clone(), r.reads.clone(), r.checked));
        if let Some((value, reads, checked)) = known {
            let is_right = match reads.stores {
                Some(stores) => checked == self.version && stores == self.count_stores(),
                None => checked == self.version || reads.entities.values().all(|(e, version)| e.upgrade().is_some_and(|e| e.version.get() == *version)),
            };
            if is_right {
                if let Some(known) = entity.lazy.borrow_mut().iter_mut().find(|r| r.code == code) {
                    known.checked = self.version;
                }
                self.also_reads(&reads);
                return Ok(value);
            }
        }
        self.tracing.push(Reads::default());
        let result = self.computed(body, this, span);
        let reads = Rc::new(self.tracing.pop().unwrap_or_default());
        let value = result?;
        self.also_reads(&reads);
        let mut all = entity.lazy.borrow_mut();
        all.retain(|r| r.code != code);
        all.push(Remembered { code, value: value.clone(), reads, checked: self.version });
        Ok(value)
    }

    /// The code around a `lazy` property depends on what that read, also if it did not run now.
    fn also_reads(&mut self, reads: &Reads<'a>) {
        if let Some((owner, wide)) = &mut self.reading {
            *wide |= reads.stores.is_some() || reads.entities.keys().any(|e| *e != *owner as usize);
        }
        if let Some(outer) = self.tracing.last_mut() {
            outer.stores = outer.stores.or(reads.stores);
            outer.entities.extend(reads.entities.iter().map(|(at, (entity, version))| (*at, (entity.clone(), *version))));
        }
    }

    pub fn implementation(&self, function: &'a Function, value: &Value<'a>, span: Span) -> Eval<'a, usize> {
        let all = self.implementations.get(&(function as *const Function));
        match all.and_then(|all| all.iter().find(|(ty, _)| value.has_type(ty))) {
            Some((_, id)) => Ok(*id),
            None => crash(span, format!("this value has no `{}`; this is a bug in Invar", function.name.text)),
        }
    }

    fn entity_member(&mut self, entity: &Rc<Entity<'a>>, name: &str, span: Span) -> Eval<'a, Option<Value<'a>>> {
        let part = self.part(entity, name);
        if let Some((owner, wide)) = &mut self.reading {
            *wide |= !std::ptr::eq(*owner, Rc::as_ptr(entity)) || matches!(part, Some(Part::Many(..)));
        }
        let stores = if matches!(part, Some(Part::Many(..))) && !self.tracing.is_empty() { Some(self.count_stores()) } else { None };
        if let Some(reads) = self.tracing.last_mut() {
            reads.entities.entry(key(entity)).or_insert_with(|| (Rc::downgrade(entity), entity.version.get()));
            reads.stores = reads.stores.or(stores);
        }
        Ok(Some(match part {
            None if name == "id" => Value::Id(entity.ty, entity.id),
            None => return Ok(None),
            Some(Part::Field(field)) => entity.fields.borrow()[field].clone(),
            Some(Part::Table(table)) => Value::List(entity.tables.borrow()[table].clone()),
            Some(Part::Many(target, field)) => {
                let mut found = Vec::new();
                for store in self.stores.iter().filter_map(Weak::upgrade).filter(|s| !s.is_gone()) {
                    let TypeKindInfo::Entity(info) = &self.program.types[store.ty].kind else { continue };
                    let this = Value::Entity(entity.clone());
                    // In an entity with type parameters, this may be one of several tables. Only what links here counts.
                    for (table, _) in info.tables.iter().enumerate().filter(|(_, (_, held))| overlap(held, target)) {
                        for item in store.tables.borrow()[table].iter() {
                            if matches!(item, Value::Entity(e) if e.fields.borrow()[field] == this) {
                                found.push(item.clone());
                            }
                        }
                    }
                }
                Value::list(found)
            }
            Some(Part::Expose(path)) => {
                let mut value = Value::Entity(entity.clone());
                for step in path {
                    // Exposed parts can be computed, and those are found by type.
                    let next = match &value {
                        Value::Entity(e) => match self.entity_member(&e.clone(), &step.text, span)? {
                            None => match self.attached.iter().filter(|(ty, _)| ty.id() == Some(e.ty)).find_map(|(_, m)| m.get(step.text.as_str())).copied() {
                                Some(Attachment::Computed(body)) => Some(self.computed(body, &value, span)?),
                                Some(Attachment::Lazy(body)) => Some(self.lazy(body, &value, span)?),
                                _ => None,
                            },
                            found => found,
                        },
                        _ => None,
                    };
                    let Some(next) = next else { return unsupported(step.span, "this `expose`") };
                    value = next;
                }
                value
            }
        }))
    }

    /// `a.b`, `a[b]` and `f(a)`. `None` means that a `?.` stopped the chain.
    fn chain(&mut self, expr: &'a Expr, env: &mut Env<'a>) -> Eval<'a, Option<Value<'a>>> {
        match &expr.kind {
            ExprKind::Member { object, name, optional } => {
                if let Some(value) = self.static_member(object, name, None, expr.span, env)? {
                    return Ok(Some(value));
                }
                let Some(value) = self.receiver(object, *optional, env)? else { return Ok(None) };
                match self.member_at(&value, &name.text, name.span, true, env)? {
                    Some(value) => Ok(Some(value)),
                    None => unsupported(name.span, &format!("`{}`", name.text)),
                }
            }
            ExprKind::Index { object, index } => {
                let Some(value) = self.chain(object, env)? else { return Ok(None) };
                if let ExprKind::Range { start, end, inclusive } = &index.kind {
                    return self.part_of_list(&value, start, end, *inclusive, index.span, env).map(Some);
                }
                let at = self.expr(index, env)?;
                self.index(&value, &at, index.span).map(Some)
            }
            ExprKind::Call { function, args, .. } => self.call(function, args, expr.span, env),
            _ => self.expr(expr, env).map(Some),
        }
    }

    fn receiver(&mut self, object: &'a Expr, optional: bool, env: &mut Env<'a>) -> Eval<'a, Option<Value<'a>>> {
        let value = self.chain(object, env)?;
        Ok(value.filter(|v| !(optional && v.is_none())))
    }

    /// `items[1..<4]`
    fn part_of_list(&mut self, value: &Value<'a>, start: &'a Option<Box<Expr>>, end: &'a Option<Box<Expr>>, inclusive: bool, span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let mut bound = |bound: &'a Option<Box<Expr>>| match bound {
            Some(bound) => self.expr(bound, env).map(Some),
            None => Ok(None),
        };
        let (start, end) = (bound(start)?, bound(end)?);
        let Value::List(items) = value else { return unsupported(span, "a part of this") };
        let place = |bound: &Option<Value<'a>>, missing: usize, last: usize| match bound {
            Some(Value::Int(i)) => usize::try_from(*i).ok().filter(|i| *i <= last).ok_or(*i),
            _ => Ok(missing),
        };
        let length = items.len();
        // The last element that `..=` can name comes one before the last place that `..<` can.
        let last = if inclusive { length.wrapping_sub(1) } else { length };
        let outside = |i: i64| crash(span, format!("{i} lies outside the list, which has {length}, counted from 0"));
        let start = match place(&start, 0, length) {
            Ok(start) => start,
            Err(i) => return outside(i),
        };
        let end = match place(&end, length, last) {
            Ok(end) if inclusive && length > 0 => end + 1,
            Ok(end) if !inclusive => end,
            Ok(end) => return outside(end as i64),
            Err(i) => return outside(i),
        };
        Ok(Value::list(items.get(start..end).unwrap_or(&[]).to_vec()))
    }

    fn index(&mut self, value: &Value<'a>, at: &Value<'a>, span: Span) -> Eval<'a> {
        match (value, at) {
            (Value::List(items), Value::Int(i)) => match usize::try_from(*i).ok().and_then(|i| items.get(i)) {
                Some(item) => Ok(item.clone()),
                None => out_of_range(*i, items.len(), span),
            },
            (Value::Buffer(buffer), Value::Int(i)) => {
                let items = buffer.items.borrow();
                match usize::try_from(*i).ok().and_then(|i| items.get(i)) {
                    Some(item) => Ok(item.clone()),
                    None => outside_buffer(*i, items.len(), span),
                }
            }
            (Value::Map(map), key) => Ok(map.get(key).cloned().unwrap_or(Value::None)),
            (Value::Ordered(BI_MAP, items), key) => Ok(inner_map(items, 0).get(key).cloned().unwrap_or(Value::None)),
            (Value::Ordered(SORTED_MAP, items), key) => Ok(match self.find_in(items, key, span)? {
                (i, true) => collections::entry_value(&items[i]),
                _ => Value::None,
            }),
            _ => unsupported(span, "this index"),
        }
    }

    /// `Shape.Circle`, `Int.max`, `Int.parse(...)` or `fs.read_text(...)`.
    fn static_member(&mut self, object: &'a Expr, name: &'a Name, args: Option<&'a [Arg]>, span: Span, env: &mut Env<'a>) -> Eval<'a, Option<Value<'a>>> {
        let ExprKind::Name(first) = &object.kind else { return Ok(None) };
        if local(env, first).is_some() {
            return Ok(None);
        }
        if let Some((_, group)) = crate::check::MODULES.iter().find(|(n, _)| n == first) {
            if self.program.globals.contains_key(&object.span) {
                return Ok(None);
            }
            let Some(function) = library(group, &name.text) else {
                return unsupported(span, &format!("`{first}.{}`", name.text));
            };
            let ty = self.program.notes.get(&name.span);
            if args.is_none() && !crate::check::has_attribute(function, "property") {
                return Ok(Some(Value::Func(Rc::new(Func::Library(group, function, Value::Void, ty)))));
            }
            let values = self.present_args(args.unwrap_or(&[]), &function.params, env)?;
            return self.call_library(group, &name.text, Value::Void, values, ty, span).map(Some);
        }
        let list = args.unwrap_or(&[]);
        if let Some(id) = self.type_at(object.span) {
            return match &self.program.types[id].kind {
                TypeKindInfo::Enum(all) => {
                    let Some(variant) = all.iter().position(|(n, _)| *n == name.text) else {
                        return unsupported(span, "this variant");
                    };
                    self.build_variant(id, variant, list, env).map(Some)
                }
                TypeKindInfo::Entity(info) if info.is_store && name.text == "in_memory" => {
                    let waits = match list {
                        [arg] => self.expr(&arg.value, env)?.is_true(),
                        _ => false,
                    };
                    let store = self.create(id, Vec::new(), span)?;
                    if let Value::Entity(store) = &store {
                        store.waits.set(waits);
                    }
                    Ok(Some(store))
                }
                TypeKindInfo::Entity(info) if info.is_store => {
                    let [arg] = list else { return unsupported(span, "this") };
                    let Value::Str(path) = self.expr(&arg.value, env)? else { return unsupported(span, "this") };
                    self.open_store(id, &path, span).map(Some)
                }
                // A constant may be a single capital, like a type.
                _ => Ok(None),
            };
        }
        let sized = SIZED.iter().find(|(n, ..)| n == first);
        if sized.is_none() && !["Int", "Float", "Decimal", "Date", "Duration", "Instant"].contains(&first.as_str()) {
            return Ok(None);
        }
        let arg = match list {
            [arg] => self.expr(&arg.value, env)?,
            _ => Value::Void,
        };
        let present = |value: Option<Value<'a>>| Ok(Some(value.unwrap_or(Value::None)));
        match (first.as_str(), name.text.as_str(), arg) {
            ("Instant", "now", _) => present(Some(Value::Instant(crate::time::now()))),
            ("Instant", "parse", Value::Str(text)) => present(crate::time::read_instant(&text).map(Value::Instant)),
            ("Duration", unit, Value::Int(count)) => {
                let size = crate::time::UNITS.iter().find(|(name, _)| *name == unit).map_or(0, |(_, size)| *size);
                match count.checked_mul(size) {
                    Some(micros) => present(Some(Value::Duration(micros))),
                    None => crash(span, "this is too long for a `Duration`"),
                }
            }
            ("Date", "today", _) => present(Some(Value::Date(today()))),
            ("Int", "min", _) => present(Some(Value::Int(i64::MIN))),
            ("Int", "max", _) => present(Some(Value::Int(i64::MAX))),
            ("Int", "from", value) => present(Some(value)),
            ("Int", "parse", Value::Str(text)) => present(text.parse().ok().map(Value::Int)),
            ("Float", "parse", Value::Str(text)) => {
                // Rust also reads words such as `inf`.
                let plain = text.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
                let number = text.parse::<f64>().ok().filter(|n| plain && n.is_finite());
                present(number.map(Value::Float))
            }
            ("Decimal", "parse", Value::Str(text)) => present(Decimal::parse(&text).map(Value::Decimal)),
            ("Date", "parse", Value::Str(text)) => present(parse_date(&text).map(Value::Date)),
            (_, member, arg) => {
                let Some(&(sized, low, high)) = sized else { return unsupported(span, "this") };
                let number = match (member, arg) {
                    ("min", _) => Some(low),
                    ("max", _) => Some(high),
                    ("from", Value::Int(n)) => Some(n.into()),
                    ("parse", Value::Str(text)) => text.parse::<i128>().ok(),
                    _ => None,
                };
                present(number.filter(|n| (low..=high).contains(n)).map(|n| Value::Sized(sized, n)))
            }
        }
    }

    fn variant(&mut self, span: Span, name: &Name, args: &'a [Arg], env: &mut Env<'a>) -> Eval<'a> {
        if let Some(Ty::Named(id) | Ty::Generic(id, _)) = self.program.notes.get(&span).map(Ty::present)
            && let TypeKindInfo::Enum(all) = &self.program.types[*id].kind
            && let Some(variant) = all.iter().position(|(n, _)| *n == name.text)
        {
            return self.build_variant(*id, variant, args, env);
        }
        unsupported(span, "this code")
    }

    fn build_variant(&mut self, id: usize, variant: usize, args: &'a [Arg], env: &mut Env<'a>) -> Eval<'a> {
        let values = match (self.variants.get(&id), &self.program.types[id].kind) {
            (Some(all), _) => self.header_args(args, &all[variant].fields, env)?,
            (None, TypeKindInfo::Enum(all)) => self.plain_args(args, &all[variant].1, env)?,
            _ => Vec::new(),
        };
        Ok(Value::Enum(id, variant, parts(values)))
    }

    // ------------------------------------------------------------ Calls

    /// Runs the arguments in the order they are written, and puts each in its parameter's place.
    fn args(&mut self, args: &'a [Arg], params: &[Param], env: &mut Env<'a>) -> Eval<'a, Vec<Option<Value<'a>>>> {
        let mut out: Vec<Option<Value<'a>>> = vec![None; params.len()];
        for (i, arg) in args.iter().enumerate() {
            let value = self.expr(&arg.value, env)?;
            let index = match &arg.label {
                Some(label) => params.iter().position(|p| p.name.text == label.text),
                None => Some(i),
            };
            if let Some(place) = index.and_then(|i| out.get_mut(i)) {
                *place = Some(value);
            }
        }
        Ok(out)
    }

    /// The arguments for a library function. Its defaults are plain literals.
    fn present_args(&mut self, args: &'a [Arg], params: &[Param], env: &mut Env<'a>) -> Eval<'a, Vec<Value<'a>>> {
        let mut values = self.args(args, params, env)?;
        for (value, param) in values.iter_mut().zip(params) {
            if let (None, Some(default)) = (&value, &param.default) {
                // Not by `expr`, because places in the prelude mean nothing in the program.
                *value = Some(match &default.kind {
                    ExprKind::Int(digits) => Value::Int(digits.parse().unwrap_or_default()),
                    ExprKind::Bool(b) => Value::Bool(*b),
                    _ => Value::None,
                });
            }
        }
        Ok(values.into_iter().flatten().collect())
    }

    /// The arguments for a type that was not declared in the source, and so has no defaults.
    fn plain_args(&mut self, args: &'a [Arg], fields: &[crate::check::ParamInfo], env: &mut Env<'a>) -> Eval<'a, Vec<Value<'a>>> {
        let mut out = vec![Value::None; fields.len()];
        for (i, arg) in args.iter().enumerate() {
            let place = match &arg.label {
                Some(label) => fields.iter().position(|f| f.name == label.text),
                None => Some(i),
            };
            let value = self.expr(&arg.value, env)?;
            if let Some(place) = place.and_then(|i| out.get_mut(i)) {
                *place = value;
            }
        }
        Ok(out)
    }

    /// The arguments for a header, with its defaults filled in.
    fn header_args(&mut self, args: &'a [Arg], header: &'a [Param], env: &mut Env<'a>) -> Eval<'a, Vec<Value<'a>>> {
        let given = self.args(args, header, env)?;
        let mut out = Vec::with_capacity(header.len());
        for (value, param) in given.into_iter().zip(header) {
            out.push(match (value, &param.default) {
                (Some(value), _) => value,
                (None, Some(default)) => self.expr(default, &mut Env::default())?,
                (None, None) => return unsupported(param.name.span, "a missing value"),
            });
        }
        Ok(out)
    }

    /// The default of a field in a header, or in a variant's.
    pub fn header_default(&mut self, id: usize, variant: Option<usize>, field: usize) -> Eval<'a> {
        let header = match variant {
            Some(variant) => self.variants.get(&id).map(|all| all[variant].fields.as_slice()),
            None => self.headers.get(&id).copied(),
        };
        match header.and_then(|h| h[field].default.as_ref()) {
            Some(default) => self.expr(default, &mut Env::default()),
            None => crash(Span::default(), "a default is missing; this is a bug in Invar"),
        }
    }

    fn call(&mut self, function: &'a Expr, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a, Option<Value<'a>>> {
        if self.program.tails.contains(&span) {
            let id = match self.program.globals.get(&function.span) {
                Some(Global::Function(id)) => Some(*id),
                _ => match (&env.this, &function.kind) {
                    (Some(this), ExprKind::Name(name)) => self.target(this, name, function.span)?.map(|(id, _)| id),
                    _ => None,
                },
            };
            if let Some(id) = id {
                let this = env.this.clone();
                let kinds = self.kinds_at(span, env);
                let values = self.call_args(id, this.as_ref(), None, args, &kinds, env)?;
                self.kinds = kinds;
                return Err(Stop::Again(values));
            }
        }
        if self.program.embeds.contains(&span) {
            let sources = self.sources;
            let path = match args {
                [Arg { value: Expr { kind: ExprKind::Str(parts), .. }, .. }] => if let [StrPart::Text(path)] = &parts[..] { path.as_str() } else { "" },
                _ => "",
            };
            let Some(Ok(bytes)) = sources.files.get(path) else { return unsupported(span, "this `embed`") };
            let is_text = matches!(&function.kind, ExprKind::Name(name) if name == "embed_text");
            return Ok(Some(if is_text { Value::text(String::from_utf8_lossy(bytes)) } else { Value::Bytes(bytes.clone()) }));
        }
        match &function.kind {
            ExprKind::Variant(name) => return self.variant(function.span, name, args, env).map(Some),
            ExprKind::Name(name) if local(env, name).is_none() => {
                if name == "Date" {
                    return self.make_date(args, span, env).map(Some);
                }
                if name == "Buffer" {
                    let items = match args {
                        [arg] => match self.expr(&arg.value, env)? {
                            Value::List(items) => items,
                            _ => return unsupported(span, "this buffer"),
                        },
                        _ => Arc::default(),
                    };
                    return Ok(Some(self.buffer(items)));
                }
                // A type of the program can have one of these names.
                if !self.program.globals.contains_key(&function.span) {
                    if let ("Limit", [arg]) = (name.as_str(), args) {
                        let Value::Int(most) = self.expr(&arg.value, env)? else { return unsupported(span, "this limit") };
                        return self.make_limit(most, span).map(Some);
                    }
                    if let ("SharedMap", []) = (name.as_str(), args) {
                        return Ok(Some(self.make_shared_map()));
                    }
                }
                if let ("Mutex" | "Atomic", [arg]) = (name.as_str(), args) {
                    let value = self.expr(&arg.value, env)?;
                    return self.make_shared(value, name == "Mutex", span).map(Some);
                }
                match self.program.globals.get(&function.span) {
                    Some(Global::Type(id)) => return self.make(*id, args, span, env).map(Some),
                    Some(Global::Function(id)) => return self.call_with(*id, None, None, args, span, env).map(Some),
                    _ => {}
                }
                if let Some(this) = env.this.clone()
                    && let Some((id, promised)) = self.target(&this, name, function.span)?
                {
                    return self.call_with(id, Some(this), promised, args, span, env).map(Some);
                }
                if let (Some(Global::Own), Some(this)) = (self.program.globals.get(&function.span), env.this.clone())
                    && let Some(Value::Func(func)) = self.member_at(&this, name, function.span, true, env)?
                    && let Func::Library(group, function, this, ty) = &*func
                {
                    let values = self.present_args(args, &function.params, env)?;
                    return self.call_library(group, name, this.clone(), values, *ty, span).map(Some);
                }
                let is_field = matches!(&env.this, Some(Value::Entity(e)) if self.part(e, name).is_some())
                    || matches!(&env.this, Some(Value::Data(id, _)) if self.data_field(*id, name).is_some());
                if !is_field && let Some(function) = library("Global", name) {
                    let values = self.present_args(args, &function.params, env)?;
                    return self.call_library("Global", name, Value::Void, values, None, span).map(Some);
                }
            }
            ExprKind::Member { object, name, optional } => {
                if let ExprKind::Name(first) = &object.kind
                    && let Some(scope) = local(env, first).and_then(|slot| if let Value::Scope(scope) = &*slot.borrow() { Some(scope.clone()) } else { None })
                {
                    if name.text == "actor" {
                        return self.start_actor(&scope, args, span, env).map(Some);
                    }
                    let [arg] = args else { return unsupported(span, "this") };
                    if name.text == "start" {
                        let function = self.expr(&arg.value, env)?;
                        return self.start(&scope, function, span).map(Some);
                    }
                    return self.spawn(&scope, &arg.value, span, env).map(Some);
                }
                if let Some(value) = self.static_member(object, name, Some(args), span, env)? {
                    return Ok(Some(value));
                }
                if matches!(self.program.targets.get(&name.span), Some(Target::Table)) {
                    return self.table_call(object, name.text == "add", args, span, env).map(Some);
                }
                let Some(value) = self.receiver(object, *optional, env)? else { return Ok(None) };
                if name.text == "saved"
                    && let Value::Entity(store) = &value
                    && matches!(&self.program.types[store.ty].kind, TypeKindInfo::Entity(info) if info.is_store)
                {
                    return self.wait_until_saved(store).map(Some);
                }
                if let ([arg], true) = (args, self.program.optionals.contains(&name.span)) {
                    let function = self.expr(&arg.value, env)?;
                    if value == Value::None {
                        return Ok(Some(value));
                    }
                    let found = self.call_value(&function, vec![value.clone()], span)?;
                    return Ok(Some(if name.text == "map" { found } else if found.is_true() { value } else { Value::None }));
                }
                if let (Value::Func(_), "then" | "partial", [arg]) = (&value, name.text.as_str(), args) {
                    let other = self.expr(&arg.value, env)?;
                    return Ok(Some(Value::Func(Rc::new(if name.text == "then" { Func::Joined(value, other) } else { Func::Partial(value, other) }))));
                }
                if let Some((id, promised)) = self.target(&value, &name.text, name.span)? {
                    return self.call_with(id, Some(value), promised, args, span, env).map(Some);
                }
                let Some(found) = self.member_at(&value, &name.text, name.span, true, env)? else {
                    return unsupported(name.span, &format!("`{}`", name.text));
                };
                if let Value::Func(func) = &found
                    && let Func::Library(group, function, this, ty) = &**func
                {
                    let values = self.present_args(args, &function.params, env)?;
                    return self.call_library(group, &name.text, this.clone(), values, *ty, span).map(Some);
                }
                return self.call_positional(&found, args, span, env).map(Some);
            }
            _ => {}
        }
        let function = self.expr(function, env)?;
        self.call_positional(&function, args, span, env).map(Some)
    }

    fn call_positional(&mut self, function: &Value<'a>, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let mut values = Vec::with_capacity(args.len());
        for arg in args {
            values.push(self.expr(&arg.value, env)?);
        }
        self.call_value(function, values, span)
    }

    /// The function that a name on a value stands for. For a trait, also the trait's own version of it.
    fn target(&self, value: &Value<'a>, name: &str, span: Span) -> Eval<'a, Option<(usize, Option<&'a Function>)>> {
        Ok(match self.program.targets.get(&span) {
            Some(Target::Attached(ty)) => match self.attached.get(ty).and_then(|m| m.get(name)) {
                Some(Attachment::Function(id)) => Some((*id, None)),
                _ => None,
            },
            Some(Target::Trait(function)) => Some((self.implementation(function, value, span)?, Some(function))),
            _ => None,
        })
    }

    /// What number types the type parameters of what is called here stand for.
    fn kinds_at(&self, span: Span, env: &Env<'a>) -> Kinds<'a> {
        let all = self.program.kinds.get(&span)?;
        Some(all.iter().filter_map(|(name, ty)| Some((name.as_str(), kind_of(ty, env)?))).collect())
    }

    /// `member`, for a name in the code around `env`.
    fn member_at(&mut self, value: &Value<'a>, name: &str, span: Span, with_library: bool, env: &Env<'a>) -> Eval<'a, Option<Value<'a>>> {
        self.kinds = self.kinds_at(span, env);
        let found = self.member(value, name, span, with_library);
        self.kinds = None;
        Ok(found?.map(|value| match &value {
            Value::Func(f) => match &**f {
                Func::Library(group, function, this, Some(ty @ Ty::Param(_))) => Value::Func(Rc::new(Func::Library(group, function, this.clone(), kind_of(ty, env)))),
                _ => value,
            },
            _ => value,
        }))
    }

    fn call_with(
        &mut self,
        id: usize,
        this: Option<Value<'a>>,
        promised: Option<&'a Function>,
        args: &'a [Arg],
        span: Span,
        env: &mut Env<'a>,
    ) -> Eval<'a> {
        let kinds = self.kinds_at(span, env);
        let values = self.call_args(id, this.as_ref(), promised, args, &kinds, env)?;
        self.kinds = kinds;
        self.call_declared(id, this, values, span)
    }

    /// The values for a call, with defaults filled in.
    fn call_args(
        &mut self,
        id: usize,
        this: Option<&Value<'a>>,
        promised: Option<&'a Function>,
        args: &'a [Arg],
        kinds: &Kinds<'a>,
        env: &mut Env<'a>,
    ) -> Eval<'a, Vec<Value<'a>>> {
        // Callers through a trait use the trait's parameter names and defaults.
        let params = &promised.unwrap_or(self.program.functions[id].decl).params;
        let mut values = self.args(args, params, env)?;
        for (value, param) in values.iter_mut().zip(params) {
            if value.is_none()
                && let Some(default) = &param.default
            {
                *value = Some(self.expr(default, &mut Env { vars: Vec::new(), this: this.cloned(), kinds: kinds.clone() })?);
            }
        }
        Ok(values.into_iter().flatten().collect())
    }

    pub fn call_value(&mut self, function: &Value<'a>, args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        let Value::Func(function) = function else { return unsupported(span, "this call") };
        match &**function {
            Func::Closure { params, body, env, .. } => {
                self.guard_stack(span)?;
                let mut env = env.clone();
                for (name, value) in params.iter().zip(args) {
                    bind(&mut env, &name.text, value);
                }
                self.body(body, &mut env)
            }
            Func::Declared(id, this) => self.call_declared(*id, this.clone(), args, span),
            Func::Joined(first, next) => {
                self.guard_stack(span)?;
                let value = self.call_value(first, args, span)?;
                // A function that takes nothing ignores it.
                self.call_value(next, vec![value], span)
            }
            Func::Partial(function, value) => {
                self.guard_stack(span)?;
                self.call_value(function, std::iter::once(value.clone()).chain(args).collect(), span)
            }
            Func::Library(group, function, this, ty) => {
                self.call_library(group, &function.name.text, this.clone(), args, *ty, span)
            }
        }
    }

    pub fn guard_stack(&self, span: Span) -> Eval<'a, ()> {
        self.go_on()?;
        if self.stack_base.abs_diff(stack_address()) > self.max_stack {
            return crash(span, "functions call each other too deeply; is there an end to it?");
        }
        Ok(())
    }

    pub fn call_declared(&mut self, id: usize, this: Option<Value<'a>>, args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        let kinds = self.kinds.take();
        self.guard_stack(span)?;
        let info = &self.program.functions[id];
        if info.foreign.is_some() {
            return self.call_foreign(id, &args, span);
        }
        let Some(body) = &info.decl.body else {
            return unsupported(span, "this function");
        };
        let mut env = Env { vars: Vec::with_capacity(args.len() + 4), this, kinds };
        let key = info.decl.memo.map(|most| (most, Value::Tuple(parts(env.this.iter().chain(&args).cloned().chain(env.kinds.as_ref().map(|k| Value::text(format!("{k:?}")))).collect()))));
        if let Some((_, key)) = &key
            && let Some(found) = self.memos.entry(id).or_default().found.get(key)
        {
            return Ok(found.clone());
        }
        for (param, value) in info.decl.params.iter().zip(args) {
            bind(&mut env, &param.name.text, value);
        }
        if let Some((when, _)) = info.action {
            return self.action(id, when, body, &mut env, span);
        }
        loop {
            match self.body(body, &mut env) {
                Err(Stop::Again(args)) => {
                    self.go_on()?;
                    // New places for the values, because a closure may still have the old ones.
                    env.vars.clear();
                    env.kinds = self.kinds.take();
                    for (param, value) in info.decl.params.iter().zip(args) {
                        bind(&mut env, &param.name.text, value);
                    }
                }
                Ok(value) if let Some((most, key)) = key => {
                    self.memos.entry(id).or_default().add(key, value.clone(), most);
                    return Ok(value);
                }
                result => return result,
            }
        }
    }

    fn call_foreign(&mut self, id: usize, args: &[Value<'a>], span: Span) -> Eval<'a> {
        let program = self.program;
        let info = &program.functions[id];
        let (Some(from), Some(signature)) = (info.foreign, &info.signature) else {
            return unsupported(span, "this function");
        };
        let name = &info.decl.name.text;
        let wanted = || crate::foreign::Wanted {
            library: from.library,
            decl: info.decl,
            params: signature.params.iter().map(|p| &p.ty).collect(),
            result: &signature.result,
        };
        // C code may print too, or end the program.
        let _ = self.out.lock().unwrap_or_else(|e| e.into_inner()).flush();
        let wrong = |problem: String| crash(span, format!("`{name}` cannot be used: {problem}"));
        let mut call = match self.foreign.prepare(id, &program.types, wanted, args) {
            Ok(call) => call,
            Err(problem) => return wrong(problem),
        };
        let outer = std::mem::replace(&mut self.foreign_at, span);
        if crate::check::has_attribute(info.decl, "blocking") && !self.is_alone() {
            self.call_apart(&mut call);
        } else {
            let this: *mut Self = self;
            // SAFETY: C code may call back, which uses this machine through the pointer. Nothing else uses it meanwhile.
            unsafe { call.run(this.cast()) };
        }
        self.foreign_at = outer;
        if let Some(stop) = self.foreign_stop.take() {
            return Err(stop);
        }
        call.finish(args).or_else(wrong)
    }

    /// C code calls a function of the program. After something went wrong, it gets nothing more until it returns.
    pub fn called_from_c(&mut self, function: &Value<'a>, args: Result<Vec<Value<'a>>, String>) -> Option<Value<'a>> {
        if self.foreign_stop.is_some() {
            return None;
        }
        let span = self.foreign_at;
        let result = match args {
            Ok(args) => self.call_value(function, args, span),
            Err(problem) => crash(span, format!("C calls a function wrongly: it {problem}")),
        };
        match result {
            Ok(value) => Some(value),
            Err(stop) => {
                self.foreign_stop = Some(stop);
                None
            }
        }
    }

    /// Runs the body of a function. An error that leaves it becomes a failed call.
    pub fn body(&mut self, body: &'a Body, env: &mut Env<'a>) -> Eval<'a> {
        let result = match body {
            Body::Expr(value) => self.expr(value, env),
            Body::Block(block) => self.block(block, env).map(|_| Value::Void),
        };
        match result {
            Err(Stop::Return(value)) => Ok(value),
            Err(Stop::Leave(error, _)) => Err(Stop::Fail(error)),
            result => result,
        }
    }

    fn make_date(&mut self, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let mut parts = [1, 1, 1];
        for (i, arg) in args.iter().enumerate() {
            let index = match &arg.label {
                Some(label) => ["year", "month", "day"].iter().position(|n| *n == label.text).unwrap_or(i),
                None => i,
            };
            if let Value::Int(n) = self.expr(&arg.value, env)?
                && let Some(part) = parts.get_mut(index)
            {
                *part = n;
            }
        }
        let [year, month, day] = parts;
        let small = |n: i64| u32::try_from(n).unwrap_or(0);
        if !crate::check::is_real_date(small(year), small(month), small(day)) || !(1..=9999).contains(&year) {
            return crash(span, format!("there is no date {year}-{month}-{day}"));
        }
        Ok(Value::Date(to_days(year, month, day)))
    }

    /// `Config(...)`, `UserId(5)` or `Customer(...)`
    fn make(&mut self, id: usize, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a> {
        match &self.program.types[id].kind {
            TypeKindInfo::Distinct(_) => {
                let [arg] = args else { return unsupported(span, "this") };
                Ok(Value::Distinct(id, Arc::new(self.expr(&arg.value, env)?)))
            }
            TypeKindInfo::Data(fields) => {
                let values = match self.headers.get(&id).copied() {
                    Some(header) => self.header_args(args, header, env)?,
                    // A built-in error, or a type of an older version.
                    None => self.plain_args(args, fields, env)?,
                };
                let value = Value::Data(id, parts(values));
                self.must_keep_rules(&value)?;
                Ok(value)
            }
            TypeKindInfo::Entity(_) => {
                let header = self.headers.get(&id).copied().unwrap_or(&[]);
                let values = self.header_args(args, header, env)?;
                self.create(id, values, span)
            }
            TypeKindInfo::Collection if id == GRID => {
                let header = ["rows", "columns", "item"];
                let mut found = [Value::Void, Value::Void, Value::Void];
                for (i, arg) in args.iter().enumerate() {
                    let value = self.expr(&arg.value, env)?;
                    let place = arg.label.as_ref().map_or(Some(i), |l| header.iter().position(|n| *n == l.text));
                    if let Some(place) = place.filter(|i| *i < 3) {
                        found[place] = value;
                    }
                }
                self.make_grid(&found[0], &found[1], &found[2], span)
            }
            TypeKindInfo::Collection => {
                let from = match args {
                    [arg] => self.expr(&arg.value, env)?,
                    _ => Value::list(Vec::new()),
                };
                self.converted(id, from, span)
            }
            _ => unsupported(span, "this"),
        }
    }

    // ------------------------------------------------------------ Entities

    fn create(&mut self, id: usize, mut fields: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        for i in 0..self.shapes.get(&id).map_or(0, |s| s.body.len()) {
            fields.push(self.starting_value(id, i)?);
        }
        let TypeKindInfo::Entity(info) = &self.program.types[id].kind else { return unsupported(span, "this") };
        let entity = Rc::new(Entity {
            ty: id,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            fields: Parts::from(fields).into(),
            tables: vec![Arc::default(); info.tables.len()].into(),
            stored: info.is_store.into(),
            removed: false.into(),
            owner: 0.into(),
            place: 0.into(),
            version: 0.into(),
            lazy: Default::default(),
            waits: false.into(),
        });
        if info.is_store {
            entity.owner.set(key(&entity));
            self.stores.retain(|s| s.strong_count() > 0);
            self.stores.push(Rc::downgrade(&entity));
            self.version += 1;
        }
        self.track_entity(&entity);
        if !self.marks.is_empty() {
            self.log.push(Change::Created(entity.clone(), span));
        } else if info.has_rules {
            // Only a store gets here: other entities with rules are created in actions.
            let (broken, wide) = self.broken_rule(&entity)?;
            if let Some(text) = broken {
                return crash(span, format!("a new `{}` breaks its own rule \"{text}\"", self.program.types[id].name));
            }
            if wide {
                self.wide.push(Rc::downgrade(&entity));
            }
        }
        Ok(Value::Entity(entity))
    }

    /// What a field in an entity's body starts with.
    fn starting_value(&mut self, id: usize, i: usize) -> Eval<'a> {
        let (ty, value) = self.shapes[&id].body[i];
        match value {
            Some(value) => self.expr(value, &mut Env::default()),
            None => self.default_value(ty),
        }
    }

    /// Notes the value a field had before the running action changed it.
    fn save(&mut self, entity: &Rc<Entity<'a>>, field: usize) {
        if let Some(mark) = self.marks.last_mut()
            && mark.saved.insert((key(entity), field))
        {
            let old = entity.fields.borrow()[field].clone();
            self.log.push(Change::Field(entity.clone(), field, old));
        }
    }

    fn action(&mut self, id: usize, when: Option<&'a Expr>, body: &'a Body, env: &mut Env<'a>, span: Span) -> Eval<'a> {
        let name = &self.program.functions[id].decl.name.text;
        let after = self.plan_after(id, env, span);
        if let Some(Value::Entity(this)) = &env.this
            && this.removed.get()
        {
            let message = format!("this `{}` was removed", self.program.types[this.ty].name);
            return self.failure("NotAllowed", message);
        }
        if let Some(when) = when
            && !self.expr(when, env)?.is_true()
        {
            return self.failure("NotAllowed", format!("`{name}` is not allowed now"));
        }
        self.marks.push(Mark { start: self.log.len(), saved: HashSet::new(), afters: self.afters.planned.len() });
        let mut result = self.body(body, env);
        if result.is_ok()
            && self.marks.len() == 1
            && let Err((error, message)) = self.check_rules()?
        {
            result = self.failure(error, message);
        }
        if result.is_ok() && self.marks.len() == 1 && !self.saved.is_empty() {
            match self.batches() {
                Ok(batches) => self.send(batches),
                Err(problem) => result = self.failure("NotAllowed", problem),
            }
        }
        match result {
            // The program ends, so there is nothing to undo.
            Err(Stop::Crash(_)) => return result,
            Err(_) => {
                self.undo();
                // An action that was undone never happened.
                let before = self.marks.last().map_or(0, |m| m.afters);
                self.afters.planned.truncate(before);
            }
            Ok(_) => self.afters.planned.extend(after),
        }
        self.marks.pop();
        if self.marks.is_empty() {
            self.log.clear();
            self.start_afters()?;
        }
        result
    }

    /// Undoes everything since the innermost running action started.
    fn undo(&mut self) {
        let start = self.marks.last().map_or(0, |m| m.start);
        while self.log.len() > start {
            match self.log.pop() {
                Some(Change::Field(entity, field, old)) => {
                    entity.fields.borrow_mut()[field] = old;
                    self.changed(&entity);
                }
                Some(Change::Added(store, table, item)) => {
                    let mut tables = store.tables.borrow_mut();
                    let items = Arc::make_mut(&mut tables[table]);
                    if let Some(i) = position(items, &item) {
                        items.remove(i);
                    }
                    item.stored.set(false);
                    item.owner.set(0);
                    drop(tables);
                    self.changed(&store);
                }
                Some(Change::Removed(store, table, index, item)) => {
                    Arc::make_mut(&mut store.tables.borrow_mut()[table]).insert(index, Value::Entity(item.clone()));
                    item.stored.set(true);
                    item.removed.set(false);
                    self.changed(&store);
                }
                Some(Change::Created(..)) | None => {}
            }
        }
    }

    /// Checks every rule that the finished action may have affected. The result says which error it fails with, if any.
    fn check_rules(&mut self) -> Eval<'a, Result<(), (&'static str, String)>> {
        let mut seen = HashSet::new();
        let mut waiting: Vec<Rc<Entity<'a>>> = Vec::new();
        let mut see = |entity: &Rc<Entity<'a>>| {
            if seen.insert(key(entity)) {
                waiting.push(entity.clone());
            }
        };
        for change in &self.log {
            match change {
                Change::Field(entity, ..) => see(entity),
                Change::Created(entity, at) => {
                    let info = &self.program.types[entity.ty];
                    let needs_table = self.program.for_tables.contains(at);
                    if needs_table && !entity.stored.get() && !entity.removed.get() {
                        let message = format!("this new `{}` was not added to its table before the action ended", info.name);
                        return crash(*at, message);
                    }
                    see(entity);
                }
                Change::Added(store, _, item) | Change::Removed(store, _, _, item) => {
                    see(store);
                    see(item);
                }
            }
        }
        if self.log.is_empty() {
            return Ok(Ok(()));
        }
        for entity in self.wide.iter().filter_map(Weak::upgrade) {
            if !entity.is_gone() {
                see(&entity);
            }
        }
        let mut wide = Vec::new();
        for entity in waiting {
            if entity.removed.get() {
                continue;
            }
            let mut removed = None;
            let mut is_removed = |e: &Rc<Entity<'a>>| {
                removed = e.removed.get().then_some(e.ty);
                removed.is_some()
            };
            if entity.stored.get() && entity.fields.borrow().iter().any(|v| any_entity(v, &mut is_removed)) {
                let name = |id: usize| &self.program.types[id].name;
                let message = format!("a `{}` cannot hold a removed `{}`", name(entity.ty), removed.map_or("entity", |id| name(id)));
                return Ok(Err(("NotAllowed", message)));
            }
            let mut foreign = None;
            let mut is_foreign = |e: &Rc<Entity<'a>>| {
                foreign = (e.owner.get() != 0 && e.owner.get() != entity.owner.get()).then_some(e.ty);
                foreign.is_some()
            };
            if entity.stored.get() && entity.fields.borrow().iter().any(|v| any_entity(v, &mut is_foreign)) {
                let name = |id: usize| &self.program.types[id].name;
                let message = format!("a `{}` cannot hold a `{}` of another store", name(entity.ty), foreign.map_or("entity", |id| name(id)));
                return Ok(Err(("NotAllowed", message)));
            }
            let (broken, reads_others) = self.broken_rule(&entity)?;
            if let Some(text) = broken {
                return Ok(Err(("RuleBroken", text.into())));
            }
            if reads_others {
                wide.push(Rc::downgrade(&entity));
            }
        }
        self.wide = wide;
        Ok(Ok(()))
    }

    /// The first rule that a `data` value breaks. This looks only at the value itself, and not at those inside it.
    fn broken_by(&mut self, value: &Value<'a>) -> Eval<'a, Option<&'a str>> {
        let Value::Data(id, _) = value else { return Ok(None) };
        let program = self.program;
        for (text, condition) in program.data_rules.get(id).into_iter().flatten() {
            if !self.expr(condition, &mut Env { vars: Vec::new(), this: Some(value.clone()), kinds: None })?.is_true() {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    fn must_keep_rules(&mut self, value: &Value<'a>) -> Eval<'a, ()> {
        match self.broken_by(value)? {
            Some(text) => self.failure("RuleBroken", text),
            None => Ok(()),
        }
    }

    /// What is wrong if a value is or holds `data` that breaks a rule. This is for values that no code of the program made.
    pub fn broken_inside(&mut self, value: &Value<'a>) -> Eval<'a, Option<String>> {
        let program = self.program;
        if program.data_rules.is_empty() {
            return Ok(None);
        }
        let mut ruled = Vec::new();
        any_inside(value, &mut |v| {
            if matches!(v, Value::Data(id, _) if program.data_rules.contains_key(id)) {
                ruled.push(v.clone());
            }
            false
        });
        // Those inside others come later, and a rule can count on the values inside.
        for value in ruled.iter().rev() {
            if let (Some(text), Value::Data(id, _)) = (self.broken_by(value)?, value) {
                return Ok(Some(format!("`{}` breaks the rule \"{text}\"", program.types[*id].name)));
            }
        }
        Ok(None)
    }

    /// Computes the constants that cannot change, and checks each `assert` outside functions and each `data` with rules that is
    /// made of constants. Gives what is wrong, and the constants for the machine that runs the program.
    pub fn compute(mut self) -> (Vec<Diag>, Computed<'a>) {
        let program = self.program;
        let mut wrong = self.check_certain();
        for (id, (name, is_fixed)) in program.constant_names.iter().enumerate() {
            if !is_fixed {
                continue;
            }
            let span = program.constants[id].span;
            self.steps.set(Some(MAX_STEPS));
            match self.constant(id, name, span) {
                // `check_certain` reports a broken rule.
                Ok(_) | Err(Stop::Fail(_)) => {}
                Err(stop) => wrong.extend(early_problem(stop, span, &format!("`{name}`"))),
            }
        }
        for stmt in &program.asserts {
            self.steps.set(Some(MAX_STEPS));
            if let Err(stop) = self.stmt(stmt, &mut Env::default()) {
                wrong.extend(early_problem(stop, stmt.span, "this `assert`"));
            }
        }
        let fixed = |(constant, (_, is_fixed)): (Constant<'a>, &(String, bool))| match constant {
            Constant::Done(value) if *is_fixed => Some(value),
            _ => None,
        };
        let constants = std::mem::take(&mut self.constants).into_iter().zip(&program.constant_names).map(fixed).collect();
        (wrong, Computed(constants))
    }

    /// Takes the constants that the compiler computed.
    pub fn use_computed(&mut self, computed: Computed<'a>) {
        for (constant, value) in self.constants.iter_mut().zip(computed.0) {
            if let Some(value) = value {
                *constant = Constant::Done(value);
            }
        }
    }

    /// Makes the `data` with rules that consists of constants, to find the ones that break a rule.
    fn check_certain(&mut self) -> Vec<Diag> {
        let program = self.program;
        let mut wrong: Vec<Diag> = Vec::new();
        let mut all: Vec<&'a Expr> = program.certain.iter().collect();
        // The ones inside others first, so that each mistake is reported once.
        all.sort_by_key(|e| e.span.end - e.span.start);
        for expr in all {
            if wrong.iter().any(|d| d.span.start >= expr.span.start && d.span.end <= expr.span.end) {
                continue;
            }
            self.steps.set(Some(MAX_STEPS));
            match self.expr(expr, &mut Env::default()) {
                Err(Stop::Cancel) => wrong.extend(early_problem(Stop::Cancel, expr.span, "this value")),
                Err(Stop::Fail(Value::Data(_, message))) => wrong.push(Diag::new(expr.span, format!("this breaks the rule \"{}\"", message.first().map_or(String::new(), |m| self.show(m))))),
                Err(Stop::Crash(problem)) => wrong.push(*problem),
                _ => {}
            }
        }
        wrong
    }

    /// The first rule that an entity breaks, and whether its rules read other entities.
    fn broken_rule(&mut self, entity: &Rc<Entity<'a>>) -> Eval<'a, (Option<&'a str>, bool)> {
        let mut wide = false;
        for i in 0..self.shapes.get(&entity.ty).map_or(0, |s| s.rules.len()) {
            let (text, condition) = self.shapes[&entity.ty].rules[i];
            self.reading = Some((Rc::as_ptr(entity), false));
            let holds = self.expr(condition, &mut Env { vars: Vec::new(), this: Some(Value::Entity(entity.clone())), kinds: None });
            wide |= self.reading.take().is_some_and(|(_, wide)| wide);
            if !holds?.is_true() {
                return Ok((Some(text), wide));
            }
        }
        Ok((None, wide))
    }

    /// `customers.add(...)` and `customers.remove(...)`
    fn table_call(&mut self, table: &'a Expr, adds: bool, args: &'a [Arg], span: Span, env: &mut Env<'a>) -> Eval<'a> {
        let (store, name) = match &table.kind {
            ExprKind::Name(name) => (env.this.clone(), name),
            ExprKind::Member { object, name, .. } => (Some(self.expr(object, env)?), &name.text),
            _ => (None, &String::new()),
        };
        let Some(Value::Entity(store)) = store else { return unsupported(span, "this table") };
        let (Some(Part::Table(table)), [arg]) = (self.part(&store, name), args) else {
            return unsupported(span, "this table");
        };
        let value = self.expr(&arg.value, env)?;
        let Value::Entity(item) = &value else { return unsupported(span, "this table") };
        let place = if item.stored.get() { position(&store.tables.borrow()[table], item) } else { None };
        if adds {
            if place.is_some() {
                return Ok(value);
            }
            if item.stored.get() {
                return crash(span, format!("this `{}` is already in another store", self.program.types[item.ty].name));
            }
            if item.removed.get() {
                return crash(span, format!("this `{}` was removed, so it cannot be added again", self.program.types[item.ty].name));
            }
            Arc::make_mut(&mut store.tables.borrow_mut()[table]).push(value.clone());
            self.changed(&store);
            item.stored.set(true);
            item.owner.set(key(&store));
            item.place.set(table + 1);
            self.log.push(Change::Added(store.clone(), table, item.clone()));
            return Ok(value);
        }
        let Some(index) = place else { return Ok(Value::Void) };
        self.unlink(item)?;
        Arc::make_mut(&mut store.tables.borrow_mut()[table]).remove(index);
        self.changed(&store);
        item.stored.set(false);
        item.removed.set(true);
        self.log.push(Change::Removed(store.clone(), table, index, item.clone()));
        Ok(Value::Void)
    }

    /// Clears the links to an entity that is about to be removed, or fails if one of them is required.
    fn unlink(&mut self, item: &Rc<Entity<'a>>) -> Eval<'a, ()> {
        let target = Value::Entity(item.clone());
        let mut changes = Vec::new();
        for holder in self.entities.iter().filter_map(Weak::upgrade) {
            if Rc::ptr_eq(&holder, item) || holder.is_gone() {
                continue;
            }
            let TypeKindInfo::Entity(info) = &self.program.types[holder.ty].kind else { continue };
            for (i, field) in info.fields.iter().enumerate() {
                // Most entities have nothing to do with it, so this does not count as using them. A change does.
                let Some(fields) = holder.fields.peek() else { continue };
                let value = &fields[i];
                if !any_entity(value, &mut |e| Rc::ptr_eq(e, item)) {
                    continue;
                }
                match (&field.ty, value) {
                    (Ty::Optional(_), Value::Entity(_)) => changes.push((holder.clone(), i, Value::None)),
                    (_, Value::List(items)) if items.iter().all(|v| matches!(v, Value::Entity(_))) => {
                        let rest = items.iter().filter(|v| **v != target).cloned().collect();
                        changes.push((holder.clone(), i, Value::list(rest)));
                    }
                    (_, Value::Ordered(DEQUE, items)) if held(DEQUE, items).iter().all(|v| matches!(v, Value::Entity(_))) => {
                        let rest = held(DEQUE, items).iter().filter(|v| **v != target).cloned().collect();
                        changes.push((holder.clone(), i, stored_as(DEQUE, rest)));
                    }
                    (_, Value::Set(items)) if items.keys().all(|v| matches!(v, Value::Entity(_))) => {
                        let mut rest = items.clone();
                        Arc::make_mut(&mut rest).remove(&target);
                        changes.push((holder.clone(), i, Value::Set(rest)));
                    }
                    _ if holder.stored.get() => {
                        let name = |id: usize| &self.program.types[id].name;
                        let message = format!("a `{}` still needs this `{}`", name(holder.ty), name(item.ty));
                        return self.failure("StillReferenced", message);
                    }
                    _ => {}
                }
            }
        }
        for (holder, field, value) in changes {
            self.save(&holder, field);
            holder.fields.borrow_mut()[field] = value;
            self.changed(&holder);
        }
        Ok(())
    }
}

/// What a `memo` function gave before, by its values.
#[derive(Default)]
struct Memo<'a> {
    found: HashMap<Value<'a>, Value<'a>>,
    /// The oldest first.
    order: std::collections::VecDeque<Value<'a>>,
}

impl<'a> Memo<'a> {
    fn add(&mut self, key: Value<'a>, value: Value<'a>, most: usize) {
        if self.order.len() >= most
            && let Some(oldest) = self.order.pop_front()
        {
            self.found.remove(&oldest);
        }
        if self.found.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
    }
}

// ---------------------------------------------------------------- Helpers

pub(crate) fn bind<'a>(env: &mut Env<'a>, name: &'a str, value: Value<'a>) {
    env.vars.push((name, Slot::new(value.into())));
}

fn local<'e, 'a>(env: &'e Env<'a>, name: &str) -> Option<&'e Slot<'a>> {
    env.vars.iter().rev().find(|(n, _)| *n == name).map(|(_, slot)| slot)
}

fn position<'a>(items: &[Value<'a>], item: &Rc<Entity<'a>>) -> Option<usize> {
    // Usually the entity was added recently.
    items.iter().rposition(|v| matches!(v, Value::Entity(e) if Rc::ptr_eq(e, item)))
}

/// Whether a value is, or contains, an entity that passes the test.
fn any_entity<'a>(value: &Value<'a>, test: &mut dyn FnMut(&Rc<Entity<'a>>) -> bool) -> bool {
    any_inside(value, &mut |v| if let Value::Entity(entity) = v { test(entity) } else { false })
}

/// Whether a value, or one inside it, passes the test. It does not look inside entities.
fn any_inside<'a>(value: &Value<'a>, test: &mut dyn FnMut(&Value<'a>) -> bool) -> bool {
    if test(value) {
        return true;
    }
    match value {
        Value::List(items) | Value::Tuple(items) | Value::Data(_, items) | Value::Enum(_, _, items) | Value::Ordered(_, items) => {
            items.iter().any(|v| any_inside(v, test))
        }
        Value::Map(map) => map.entries().any(|(k, v)| any_inside(k, test) || any_inside(v, test)),
        Value::Set(items) => items.keys().any(|v| any_inside(v, test)),
        Value::Entry(entry) => any_inside(&entry.0, test) || any_inside(&entry.1, test),
        Value::Distinct(_, inner) => any_inside(inner, test),
        _ => false,
    }
}

fn out_of_range<'a, T>(index: i64, length: usize, span: Span) -> Eval<'a, T> {
    crash(span, format!("there is no element {index}; the list has {length}, counted from 0"))
}

pub(crate) fn outside_buffer<'a, T>(index: i64, length: usize, span: Span) -> Eval<'a, T> {
    crash(span, format!("there is no element {index}; the buffer has {length}, counted from 0"))
}

/// Changes the part of a value that the steps lead to.
fn walk<'a>(machine: &mut Machine<'a, '_>, value: &mut Value<'a>, steps: &[Step<'a>], change: &mut dyn FnMut(&mut Value<'a>) -> Eval<'a, ()>) -> Eval<'a, ()> {
    let Some((step, rest)) = steps.split_first() else { return change(value) };
    match (value, step) {
        (Value::Data(_, fields) | Value::Tuple(fields) | Value::Enum(_, _, fields), Step::Field(i)) => walk(machine, &mut Arc::make_mut(fields)[*i], rest, change),
        (Value::List(items), Step::Index(Value::Int(i), span)) => {
            let length = items.len();
            match usize::try_from(*i).ok().filter(|i| *i < length) {
                Some(i) => walk(machine, &mut Arc::make_mut(items)[i], rest, change),
                None => out_of_range(*i, length, *span),
            }
        }
        (Value::Buffer(buffer), Step::Index(Value::Int(i), span)) => {
            let mut items = buffer.items.borrow_mut();
            let length = items.len();
            match usize::try_from(*i).ok().filter(|i| *i < length) {
                Some(i) => walk(machine, &mut Arc::make_mut(&mut items)[i], rest, change),
                None => outside_buffer(*i, length, *span),
            }
        }
        (Value::Map(map), Step::Index(key, span)) => {
            let map = Arc::make_mut(map);
            if let Some(value) = map.get_mut(key) {
                return walk(machine, value, rest, change);
            }
            if !rest.is_empty() {
                return crash(*span, "the map has no such key");
            }
            let mut value = Value::Void;
            change(&mut value)?;
            map.set(key.clone(), value);
            Ok(())
        }
        (Value::Ordered(BI_MAP, items), Step::Index(key, span)) => {
            let Some(mut value) = inner_map(items, 0).get(key).cloned().or(rest.is_empty().then_some(Value::Void)) else {
                return crash(*span, "the map has no such key");
            };
            walk(machine, &mut value, rest, change)?;
            compound_add(BI_MAP, Arc::make_mut(items), Value::Entry(Arc::new((key.clone(), value))), 1);
            Ok(())
        }
        (Value::Ordered(SORTED_MAP, items), Step::Index(key, span)) => {
            let (place, is_there) = machine.find_in(items, key, *span)?;
            if !is_there && !rest.is_empty() {
                return crash(*span, "the map has no such key");
            }
            let items = Arc::make_mut(items);
            if !is_there {
                let mut value = Value::Void;
                change(&mut value)?;
                items.insert(place, Value::Entry(Arc::new((key.clone(), value))));
                return Ok(());
            }
            let Value::Entry(entry) = &mut items[place] else { return Ok(()) };
            walk(machine, &mut Arc::make_mut(entry).1, rest, change)
        }
        (_, Step::Field(_)) => Ok(()),
        (_, Step::Index(_, span)) => unsupported(*span, "this assignment"),
    }
}

/// Whether an expression only reads, so that it does not matter when that happens.
fn is_calm(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::Name(_) | ExprKind::SelfValue => true,
        ExprKind::Str(parts) => parts.iter().all(|p| if let StrPart::Expr(e) = p { is_calm(e) } else { true }),
        ExprKind::Member { object, .. } => is_calm(object),
        ExprKind::Tuple(items) => items.iter().all(is_calm),
        ExprKind::Unary { value, .. } => is_calm(value),
        ExprKind::Binary { left, right, .. } => is_calm(left) && is_calm(right),
        _ => false,
    }
}

/// Puts a value back together from the values its pattern's names now hold.
fn rebuild<'a>(pattern: &Pattern, value: &Value<'a>, names: &mut std::slice::Iter<(&'a str, Slot<'a>)>) -> Value<'a> {
    let mut all = |patterns: &[Pattern], values: &[Value<'a>]| {
        parts(patterns.iter().zip(values).map(|(p, v)| rebuild(p, v, names)).collect())
    };
    match (&pattern.kind, value) {
        (PatternKind::Tuple(patterns), Value::Tuple(parts)) => Value::Tuple(all(patterns, parts)),
        (PatternKind::Data { fields, .. }, Value::Data(id, parts)) => Value::Data(*id, all(fields, parts)),
        (PatternKind::Variant { fields, .. }, Value::Enum(id, variant, parts)) => {
            Value::Enum(*id, *variant, all(fields, parts))
        }
        (PatternKind::Name(_) | PatternKind::Typed { .. }, _) => {
            names.next().map_or_else(|| value.clone(), |(_, slot)| slot.borrow().clone())
        }
        _ => value.clone(),
    }
}

/// How many calls and rounds of loops the compiler makes for one constant.
const MAX_STEPS: u32 = 1_000_000;

/// The values of the constants that the compiler computed.
#[derive(Default)]
pub(crate) struct Computed<'a>(Vec<Option<Value<'a>>>);

/// What went wrong while the compiler ran something. `what` is at `span`.
fn early_problem(stop: Stop, span: Span, what: &str) -> Option<Diag> {
    match stop {
        Stop::Cancel => Some(Diag::new(span, format!("{what} takes too many steps to compute while compiling")).help("is there an end to it? If so, compute it in a function")),
        Stop::Crash(problem) => {
            let is_inside = problem.span.start >= span.start && problem.span.end <= span.end;
            let note = format!("this happened while the compiler computed {what}");
            Some(match (&problem.help, is_inside) {
                (_, true) => *problem,
                (Some(help), _) => {
                    let help = format!("{help}; {note}");
                    problem.help(help)
                }
                (None, _) => problem.help(note),
            })
        }
        _ => None,
    }
}

/// The number type that a type stands for.
fn kind_of<'a>(ty: &'a Ty, env: &Env<'a>) -> Option<&'a Ty> {
    let Ty::Param(name) = ty else { return Some(ty) };
    env.kinds.as_ref()?.iter().find(|(n, _)| n == name).map(|(_, ty)| *ty)
}

/// In generic code, a number beside a value can be an `Int` where the value is something else. This gives it the value's type.
fn alike<'a>(number: &Value<'a>, other: &Value<'a>) -> Option<Value<'a>> {
    let Value::Int(n) = number else { return None };
    match other {
        Value::Float(_) => Some(Value::Float(*n as f64)),
        Value::Decimal(_) => Some(Value::Decimal(Decimal::whole((*n).into()))),
        // One that does not fit still compares as it should.
        Value::Sized(name, _) => Some(Value::Sized(name, (*n).into())),
        _ => None,
    }
}

fn compare<'a>(op: BinaryOp, a: &Value<'a>, b: &Value<'a>) -> bool {
    if let Some(a) = alike(a, b) {
        return compare(op, &a, b);
    }
    if let Some(b) = alike(b, a) {
        return compare(op, a, &b);
    }
    match op {
        BinaryOp::Equal => a == b,
        BinaryOp::NotEqual => a != b,
        BinaryOp::Less => a.order(b).is_some_and(|o| o.is_lt()),
        BinaryOp::LessEqual => a.order(b).is_some_and(|o| o.is_le()),
        BinaryOp::Greater => a.order(b).is_some_and(|o| o.is_gt()),
        _ => a.order(b).is_some_and(|o| o.is_ge()),
    }
}

pub(crate) const TOO_MANY_DIGITS: &str = "the exact result has too many digits for a `Decimal`; round it earlier, as in `.round(2)`";

/// `+`, `-` and so on. Results that do not fit are a crash, never a wrong number.
pub(crate) fn arithmetic<'a>(op: BinaryOp, a: Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a> {
    use BinaryOp::*;
    let whole = |a: i128, b: i128, low: i128, high: i128| -> Eval<'a, i128> {
        let result = match op {
            Add | AddWrap => a.checked_add(b),
            Sub | SubWrap => a.checked_sub(b),
            Mul | MulWrap => a.checked_mul(b),
            _ if b == 0 => return crash(span, "this divides by zero"),
            Div => a.checked_div(b),
            _ => a.checked_rem(b),
        };
        match result {
            Some(n) if (low..=high).contains(&n) => Ok(n),
            // The widest type is 64 bits, so the exact result of a wrapping operation always exists.
            Some(n) if matches!(op, AddWrap | SubWrap | MulWrap) => Ok((n - low).rem_euclid(high - low + 1) + low),
            _ => crash(span, "the result is too large for its type"),
        }
    };
    let decimal = |a: Decimal, b: Decimal| -> Eval<'a> {
        let result = match op {
            Add => a.add(b),
            Sub => a.subtract(b),
            Mul => a.multiply(b),
            _ => return unsupported(span, "this calculation"),
        };
        result.map_or_else(|| crash(span, TOO_MANY_DIGITS), |n| Ok(Value::Decimal(n)))
    };
    if !matches!((&a, b), (Value::Int(_), Value::Int(_))) {
        if let Some(a) = alike(&a, b) {
            return arithmetic(op, a, b, span);
        }
        if let Some(b) = alike(b, &a) {
            return arithmetic(op, a, &b, span);
        }
    }
    Ok(match (a, b) {
        (Value::Int(a), Value::Int(b)) => {
            Value::Int(whole(a.into(), (*b).into(), i64::MIN.into(), i64::MAX.into())? as i64)
        }
        (Value::Sized(name, a), Value::Sized(_, b)) => {
            let (low, high) = sized_range(name);
            Value::Sized(name, whole(a, *b, low, high)?)
        }
        (Value::Float(a), Value::Float(b)) => Value::Float(match op {
            Add => a + b,
            Sub => a - b,
            Mul => a * b,
            _ => a / b,
        }),
        (Value::Decimal(a), Value::Decimal(b)) => decimal(a, *b)?,
        (Value::Decimal(a), Value::Int(b)) => decimal(a, Decimal::whole((*b).into()))?,
        (Value::Decimal(a), Value::Sized(_, b)) => decimal(a, Decimal::whole(*b))?,
        (Value::Int(a), Value::Decimal(b)) => decimal(Decimal::whole(a.into()), *b)?,
        (Value::Sized(_, a), Value::Decimal(b)) => decimal(Decimal::whole(a), *b)?,
        (Value::Duration(a), Value::Duration(b)) => Value::Duration(whole(a.into(), (*b).into(), i64::MIN.into(), i64::MAX.into())? as i64),
        (Value::Duration(a), Value::Int(b)) | (Value::Int(a), Value::Duration(b)) => {
            Value::Duration(whole(a.into(), (*b).into(), i64::MIN.into(), i64::MAX.into())? as i64)
        }
        (Value::Instant(a), Value::Instant(b)) => Value::Duration(whole(a.into(), (*b).into(), i64::MIN.into(), i64::MAX.into())? as i64),
        (Value::Instant(a), Value::Duration(b)) => {
            let moment = whole(a.into(), (*b).into(), i64::MIN.into(), i64::MAX.into())? as i64;
            if !crate::time::is_moment(moment) {
                return crash(span, "this moment is not in the years 0 to 9999");
            }
            Value::Instant(moment)
        }
        (Value::List(mut a), Value::List(b)) => {
            Arc::make_mut(&mut a).extend(b.iter().cloned());
            Value::List(a)
        }
        (Value::Set(mut a), Value::Set(b)) if op == Add => {
            let all = Arc::make_mut(&mut a);
            b.keys().for_each(|item| all.set(item.clone(), Value::Void));
            Value::Set(a)
        }
        (Value::Set(mut a), Value::Set(b)) if op == Sub => {
            Arc::make_mut(&mut a).retain(|item| b.get(item).is_none());
            Value::Set(a)
        }
        _ => return unsupported(span, "this calculation"),
    })
}

/// The part of the library that adds functions to a value's type.
pub(crate) fn group_of(value: &Value) -> &'static str {
    match value {
        Value::Str(_) => "Text",
        Value::Enum(ORDER, ..) => "Order",
        Value::Enum(RESULT, ..) => "Result",
        Value::Int(_) | Value::Sized(..) => "Whole",
        Value::Decimal(_) => "Decimal",
        Value::Date(_) => "Day",
        Value::Duration(_) => "Duration",
        Value::Instant(_) => "Instant",
        Value::List(_) => "List",
        Value::Range(_) => "Range",
        Value::Map(_) => "Map",
        Value::Set(_) => "Set",
        Value::Ordered(kind, _) => collection_name(*kind).unwrap_or(""),
        Value::Bytes(_) => "Bytes",
        Value::Task(_) => "Task",
        Value::Sender(_) => "Sender",
        Value::Receiver(_) => "Receiver",
        Value::Pipeline(_) => "Pipeline",
        Value::Mutex(_) => "Mutex",
        Value::Actor(_) => "Actor",
        Value::Shared(shared) => shared.group(),
        Value::Buffer(_) => "Buffer",
        Value::Sequence(..) => "Iterate",
        Value::File(_) => "File",
        Value::Atomic(_) => "Atomic",
        _ => "",
    }
}
