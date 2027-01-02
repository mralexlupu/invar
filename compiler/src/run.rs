//! The runtime: what compiled code needs while it runs. It keeps entities and stores, undoes failed actions, checks rules,
//! runs tasks and windows, and does what the library says.
//!
//! It knows nothing about the source. Where it has to run code of the program, such as a rule or a closure, it calls
//! the machine code for it. The checker has already ruled out wrong types, so this reports only what can go wrong while
//! running.

mod actors;
mod circles;
mod clock;
mod parallel;
mod pipelines;
mod shared;
mod stores;
mod support;
mod turns;
mod collections;
mod sequences;
mod upgrades;
mod windows;

pub(crate) use actors::ActorEnd;
pub(crate) use pipelines::Pipeline;
pub(crate) use shared::Shared;
pub(crate) use support::{Helper, HELPERS_AT, LIMIT_AT, STOPS_AT, operator, pack_span};

use crate::ast::BinaryOp;
use crate::check::{BI_MAP, DEQUE, ORDER, RESULT, SORTED_MAP, TypeKindInfo, collection_name, overlap};
use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::image::{CodeId, Image, Part, Start};
use crate::native::Loaded;
use crate::tasks::{Hub, Scope, Token};
use crate::types::{SIZED, Ty};
use crate::value::*;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use circles::{Circles, Herd};
pub(crate) use parallel::call_atomic;
use stores::SavedStore;
use windows::Window;

/// How much stack a program may use. The thread has more, for the runtime's own needs.
const MAX_STACK: usize = 192 * 1024 * 1024;
const MAX_TASK_STACK: usize = 40 * 1024 * 1024;

/// Where output goes. Tasks take turns to write a line.
pub(crate) type Out<'o> = Arc<Mutex<&'o mut (dyn Write + Send)>>;

/// Why normal running stopped.
pub(crate) enum Stop<'a> {
    /// The loop around it ends. Compiled code says this only to the runtime, when it leaves a loop over a pipeline.
    Break,
    /// A call failed. `try` or `catch` around it deals with this.
    Fail(Value<'a>),
    /// `try` or `fail` is leaving the function with an error.
    Leave(Value<'a>, Span),
    /// A bug in the program. Nothing catches it.
    Crash(Box<Diag>),
    /// The task was cancelled. Nothing catches it, but `defer` still runs.
    Cancel,
}

pub(crate) type Eval<'a, T = Value<'a>> = Result<T, Stop<'a>>;

pub(crate) fn crash<'a, T>(span: Span, message: impl Into<String>) -> Eval<'a, T> {
    Err(Stop::Crash(Box::new(Diag::new(span, message))))
}

/// For what the checker and the code generator have ruled out.
pub(crate) fn unsupported<'a, T>(span: Span, what: &str) -> Eval<'a, T> {
    crash(span, format!("{what} cannot run; this is a bug in Sorrel"))
}

enum Constant<'a> {
    Waiting,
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
}

/// Something that can be assigned.
#[derive(Clone)]
pub(crate) struct Place<'a> {
    root: Root<'a>,
    steps: Vec<Step<'a>>,
}

#[derive(Clone)]
enum Root<'a> {
    Slot(Slot<'a>),
    Field(Rc<Entity<'a>>, usize),
    /// A variable of the code that made this, which is done with it before the variable goes.
    Local(*mut Value<'a>),
}

#[derive(Clone)]
enum Step<'a> {
    /// A part of a `data` value, tuple or variant.
    Field(usize),
    Index(Value<'a>, Span),
}

pub(crate) struct Machine<'a, 'o> {
    /// Below this address, the stack is used up. Compiled code reads it.
    stack_limit: usize,
    /// Lead to `tasks::STOPS` and the functions in `support.rs`, for compiled code.
    stops: *const AtomicU64,
    helpers: *const support::Address,
    /// Why compiled code stopped early.
    pending: Option<Stop<'a>>,
    loaded: &'a Loaded,
    pub program: &'a Image,
    pub args: Vec<String>,
    out: Out<'o>,
    pub quiet: bool,
    constants: Vec<Constant<'a>>,
    /// The results of each `memo` function.
    memos: HashMap<usize, Memo<'a>>,
    stores: Vec<Weak<Entity<'a>>>,
    entities: Herd<Entity<'a>>,
    circles: Circles<'a>,
    /// Entities with rules that read other entities, so any change may affect them.
    wide: Vec<Weak<Entity<'a>>>,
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
    hub: Arc<Hub>,
    /// Says when to stop.
    token: Arc<Token>,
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
    pub fn new(loaded: &'a Loaded, args: Vec<String>, out: Out<'o>, link: crate::ui::Link) -> Self {
        Machine {
            stack_limit: stack_address().saturating_sub(MAX_STACK),
            stops: &crate::tasks::STOPS,
            helpers: support::TABLE.as_ptr(),
            pending: None,
            loaded,
            program: &loaded.image,
            args,
            out,
            quiet: false,
            constants: loaded.image.constants.iter().map(|_| Constant::Waiting).collect(),
            memos: HashMap::new(),
            stores: Vec::new(),
            entities: Herd::new(),
            circles: Circles::new(),
            wide: Vec::new(),
            reading: None,
            log: Vec::new(),
            marks: Vec::new(),
            saved: Vec::new(),
            foreign: crate::foreign::Foreign::new(loaded.folder.clone()),
            foreign_stop: None,
            foreign_at: Span::new(0, 0),
            next_id: Arc::new(AtomicU64::new(1)),
            hub: link.hub.clone(),
            turns: turns::Turns::default(),
            window: Window::new(link),
            token: Token::new(None),
            is_task: false,
            is_cleaning: false,
            steps: None.into(),
        }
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
        self.next_id.store(1, Ordering::Relaxed);
    }

    fn type_id(&self, name: &str) -> Option<usize> {
        self.program.type_names.get(name).copied().flatten()
    }

    /// Says on which stack the program runs from now on.
    pub fn limit_stack(&mut self, most: usize) {
        self.stack_limit = stack_address().saturating_sub(most);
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

    // ------------------------------------------------------------ Code

    /// Runs a piece of compiled code.
    fn enter(&mut self, code: CodeId, args: &mut [Value<'a>], this: *const Value<'a>, kinds: Kinds, span: Span) -> Eval<'a> {
        let wanted = self.program.params[code as usize] as usize;
        if args.len() < wanted {
            return unsupported(span, "this call");
        }
        let entry = self.loaded.code(code);
        let machine: *mut Self = self;
        let mut result = Value::Void;
        // SAFETY: the code generator made this code for as many arguments, and for a program that lives as long as `'a`.
        // It uses the machine only through this pointer, and nothing else does meanwhile.
        let stopped = unsafe { entry(machine.cast(), args.as_mut_ptr().cast(), this.cast(), kinds.into(), pack_span(span), (&raw mut result).cast()) };
        if stopped == 0 {
            return Ok(result);
        }
        Err(self.pending.take().unwrap_or(Stop::Cancel))
    }

    /// Works out a value that depends on nothing around it, such as a default.
    fn run_code(&mut self, code: CodeId) -> Eval<'a> {
        self.enter(code, &mut [], std::ptr::null(), 0, Span::default())
    }

    /// Runs the first file's statements.
    pub fn entry(&mut self) -> Eval<'a, ()> {
        self.run_code(self.program.entry).map(|_| ())
    }

    /// Runs a test with these inputs.
    pub fn run_test(&mut self, code: CodeId, mut inputs: Vec<Value<'a>>) -> Eval<'a, ()> {
        self.enter(code, &mut inputs, std::ptr::null(), 0, Span::default()).map(|_| ())
    }

    /// `+`, `-` or `*` for one of the program's own types.
    fn own_operator(&mut self, op: BinaryOp, a: Value<'a>, b: Value<'a>, span: Span) -> Eval<'a> {
        let laws = &self.program.laws;
        let law = match op {
            BinaryOp::Add => laws.add,
            BinaryOp::Sub => laws.subtract,
            BinaryOp::Mul => laws.multiply,
            _ => None,
        };
        self.call_law(law, a, vec![b], span)
    }

    /// Calls a function of one of the library's traits that the type of this value has.
    pub fn call_law(&mut self, law: Option<u32>, this: Value<'a>, mut args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        let Some(law) = law else { return unsupported(span, "this calculation") };
        let id = self.implementation(law, &this, span)?;
        self.call_declared(id, Some(&this), &mut args, 0, span)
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

    /// `+`, `-` and so on for any values.
    fn calculate(&mut self, op: BinaryOp, a: Value<'a>, b: &Value<'a>, span: Span) -> Eval<'a> {
        match (&a, b) {
            (Value::Ordered(..), Value::Ordered(..)) => self.join_sets(op, a, b, span),
            (Value::Data(..) | Value::Enum(..) | Value::Distinct(..), _) => self.own_operator(op, a, b.clone(), span),
            _ => arithmetic(op, a, b, span),
        }
    }

    fn type_name(&self, ty: &Ty) -> String {
        if let Some(id) = ty.id() { self.program.types[id].name.clone() } else { "a value".into() }
    }

    // ------------------------------------------------------------ Assignment

    /// `place = new`, or `place += new` and the like.
    fn assign(&mut self, root: &Root<'a>, steps: &[Step<'a>], op: Option<BinaryOp>, mut new: Value<'a>, span: Span) -> Eval<'a, ()> {
        let Some(op) = op else {
            return self.update(root, steps, &mut |current| {
                *current = std::mem::replace(&mut new, Value::Void);
                Ok(())
            });
        };
        {
            // Only looked at here: a list that something else still holds would be copied below.
            let old = self.read(root, steps)?;
            if matches!(old, Value::Ordered(..) | Value::Data(..) | Value::Enum(..) | Value::Distinct(..)) {
                if let (Value::Ordered(kind, items), Value::Ordered(_, others)) = (&old, &new) {
                    let (kind, others) = (*kind, in_order(*kind, others));
                    if let [item] = &others[..]
                        && let Some(change) = self.planned(kind, items, if op == BinaryOp::Add { "add" } else { "remove" }, &others, span)?
                    {
                        // One more element is the usual case. This does not copy the collection.
                        drop(old);
                        return self.update(root, steps, &mut |current| {
                            change.apply(current, Some(item));
                            Ok(())
                        });
                    }
                    if matches!(kind, DEQUE | crate::check::BAG | crate::check::BIT_SET) {
                        drop(old);
                        // None of this runs code of the program.
                        return self.update(root, steps, &mut |current| {
                            crate::run::collections::join_plain(kind, op, current, &others);
                            Ok(())
                        });
                    }
                }
                let mut joined = if let Value::Ordered(..) = old { self.join_sets(op, old, &new, span)? } else { self.own_operator(op, old, new, span)? };
                return self.update(root, steps, &mut |current| {
                    *current = std::mem::replace(&mut joined, Value::Void);
                    Ok(())
                });
            }
        }
        self.update(root, steps, &mut |current| {
            let old = std::mem::replace(current, Value::Void);
            *current = arithmetic(op, old, &new, span)?;
            Ok(())
        })
    }

    /// Does `m = m.remove(key)` and the like without copying `m`, by taking it out of the variable first. What could fail or run
    /// the program's own code, such as its `compare`, happens before, so nothing sees that the variable holds nothing.
    fn change_in_place(&mut self, place: &Place<'a>, name: &str, args: Vec<Value<'a>>, span: Span) -> Eval<'a, ()> {
        match self.read(&place.root, &place.steps)? {
            Value::Ordered(kind, items) => {
                if let Some(change) = self.planned(kind, &items, name, &args, span)? {
                    // Otherwise the change would copy them.
                    drop(items);
                    return self.update(&place.root, &place.steps, &mut |current| {
                        change.apply(current, args.first());
                        Ok(())
                    });
                }
                if crate::run::collections::can_fail(kind, &items, name, &args) {
                    let mut new = self.call_library(group_of(&Value::Ordered(kind, Arc::default())), name, Value::Ordered(kind, items), args, None, span)?;
                    return self.update(&place.root, &place.steps, &mut |current| {
                        *current = std::mem::replace(&mut new, Value::Void);
                        Ok(())
                    });
                }
            }
            _ => {}
        }
        let mut held = Value::Void;
        self.update(&place.root, &place.steps, &mut |current| {
            held = std::mem::replace(current, Value::Void);
            Ok(())
        })?;
        let mut new = self.call_library(group_of(&held), name, held, args, None, span)?;
        self.update(&place.root, &place.steps, &mut |current| {
            *current = std::mem::replace(&mut new, Value::Void);
            Ok(())
        })
    }

    /// The place of a member of something that can be assigned.
    fn member_place(&mut self, mut place: Place<'a>, name: &str, span: Span) -> Eval<'a, Place<'a>> {
        match self.read(&place.root, &place.steps)? {
            Value::Entity(entity) => {
                if let Some(Part::Field(field)) = self.part(&entity, name) {
                    return Ok(Place { root: Root::Field(entity, *field), steps: Vec::new() });
                }
                let value = self.entity_member(&entity, name, span)?;
                value.map_or_else(|| unsupported(span, "this"), |value| Ok(Place { root: Root::Slot(Slot::new(value.into())), steps: Vec::new() }))
            }
            Value::Data(id, _) if let Some(field) = self.data_field(id, name) => {
                place.steps.push(Step::Field(field));
                Ok(place)
            }
            _ => unsupported(span, "this"),
        }
    }

    fn read(&mut self, root: &Root<'a>, steps: &[Step<'a>]) -> Eval<'a> {
        let mut value = match root {
            Root::Slot(slot) => slot.borrow().clone(),
            // SAFETY: the variable is there as long as the code that made the place uses it.
            Root::Local(value) => unsafe { (**value).clone() },
            Root::Field(entity, field) => entity.fields.borrow()[*field].clone(),
        };
        for step in steps {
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

    fn update(&mut self, root: &Root<'a>, steps: &[Step<'a>], change: &mut dyn FnMut(&mut Value<'a>) -> Eval<'a, ()>) -> Eval<'a, ()> {
        // The value is moved out while it changes, so that a list nobody else holds changes in place.
        match root {
            Root::Slot(slot) => {
                let mut value = slot.replace(Value::Void);
                let result = walk(self, &mut value, steps, change);
                slot.replace(value);
                result
            }
            Root::Local(variable) => {
                // SAFETY: as in `read`. No reference to the variable is kept while other code runs.
                let mut value = unsafe { std::ptr::replace(*variable, Value::Void) };
                let result = walk(self, &mut value, steps, change);
                unsafe { **variable = value };
                result
            }
            Root::Field(entity, field) => {
                self.save(entity, *field);
                let mut value = std::mem::replace(&mut entity.fields.borrow_mut()[*field], Value::Void);
                let result = walk(self, &mut value, steps, change);
                entity.fields.borrow_mut()[*field] = value;
                result
            }
        }
    }

    fn constant(&mut self, id: usize, name: &str, span: Span) -> Eval<'a> {
        match &self.constants[id] {
            Constant::Done(value) => return Ok(value.clone()),
            Constant::Waiting => {
                if let Some(value) = self.loaded.constant(id) {
                    self.constants[id] = Constant::Done(value.clone());
                    return Ok(value);
                }
            }
            Constant::Running => return crash(span, format!("the constant `{name}` needs its own value")),
        }
        self.constants[id] = Constant::Running;
        let result = match self.run_code(self.program.constants[id].code) {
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
            self.constants[id] = Constant::Waiting;
        }
        let value = result?;
        self.constants[id] = Constant::Done(value.clone());
        Ok(value)
    }

    // ------------------------------------------------------------ Members

    /// Changes a field of a `data` value, or one inside it.
    fn set_field(&self, id: usize, values: &mut Arc<Parts<'a>>, path: &[String], value: Value<'a>, span: Span) -> Eval<'a, ()> {
        let Some(field) = self.data_field(id, &path[0]) else { return unsupported(span, "this `with`") };
        let place = &mut Arc::make_mut(values)[field];
        match (&path[1..], place) {
            ([], place) => *place = value,
            (rest, Value::Data(id, values)) => self.set_field(*id, values, rest, value, span)?,
            _ => return unsupported(span, "this `with`"),
        }
        Ok(())
    }

    /// The value of `object with { ... }`, whose changes have been made, has to keep its rules, and so do those inside it.
    fn check_changed(&mut self, made: &Value<'a>, changes: &[Vec<String>]) -> Eval<'a, ()> {
        if self.program.data_rules.is_empty() {
            return Ok(());
        }
        // The innermost ones first.
        for path in changes {
            let mut inside = vec![made.clone()];
            for name in &path[..path.len() - 1] {
                let Some(Value::Data(id, parts)) = inside.last() else { break };
                let Some(i) = self.data_field(*id, name) else { break };
                inside.push(parts[i].clone());
            }
            for value in inside.iter().skip(1).rev() {
                self.must_keep_rules(value)?;
            }
        }
        self.must_keep_rules(made)
    }

    fn data_field(&self, id: usize, name: &str) -> Option<usize> {
        match &self.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields.iter().position(|f| f.name == name),
            _ => None,
        }
    }

    fn part(&self, entity: &Entity<'a>, name: &str) -> Option<&'a Part> {
        self.program.shapes.get(&entity.ty)?.parts.get(name)
    }

    /// A field or other part of a value whose type compiled code does not know.
    fn member(&mut self, value: &Value<'a>, name: &str, span: Span) -> Eval<'a> {
        let found = match value {
            Value::Data(id, fields) => self.data_field(*id, name).map(|i| fields[i].clone()),
            Value::Distinct(_, inner) if name == "value" => Some((**inner).clone()),
            Value::Entry(entry) if name == "key" => Some(entry.0.clone()),
            Value::Entry(entry) if name == "value" => Some(entry.1.clone()),
            Value::Entity(entity) => self.entity_member(entity, name, span)?,
            _ => None,
        };
        found.map_or_else(|| unsupported(span, &format!("`{name}`")), Ok)
    }

    /// The function of a trait that the type of this value has.
    pub fn implementation(&self, function: u32, value: &Value<'a>, span: Span) -> Eval<'a, usize> {
        let function = &self.program.traits[function as usize];
        match function.all.iter().find(|(ty, _)| value.has_type(ty)) {
            Some((_, id)) => Ok(*id),
            None => crash(span, format!("this value has no `{}`; this is a bug in Sorrel", function.name)),
        }
    }

    fn entity_member(&mut self, entity: &Rc<Entity<'a>>, name: &str, span: Span) -> Eval<'a, Option<Value<'a>>> {
        let part = self.part(entity, name);
        if let Some((owner, wide)) = &mut self.reading {
            *wide |= !std::ptr::eq(*owner, Rc::as_ptr(entity)) || matches!(part, Some(Part::Many(..)));
        }
        Ok(Some(match part {
            None if name == "id" => Value::Id(entity.ty, entity.id),
            None => return Ok(None),
            Some(Part::Field(field)) => entity.fields.borrow()[*field].clone(),
            Some(Part::Table(table)) => Value::List(entity.tables.borrow()[*table].clone()),
            Some(Part::Many(target, field)) => {
                let mut found = Vec::new();
                for store in self.stores.iter().filter_map(Weak::upgrade).filter(|s| !s.is_gone()) {
                    let TypeKindInfo::Entity(info) = &self.program.types[store.ty].kind else { continue };
                    let this = Value::Entity(entity.clone());
                    // In an entity with type parameters, this may be one of several tables. Only what links here counts.
                    for (table, _) in info.tables.iter().enumerate().filter(|(_, (_, held))| overlap(held, target)) {
                        for item in store.tables.borrow()[table].iter() {
                            if matches!(item, Value::Entity(e) if e.fields.borrow()[*field] == this) {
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
                        Value::Entity(e) => match self.entity_member(&e.clone(), step, span)? {
                            None => match self.program.computed.iter().find(|(ty, name, _)| *ty == e.ty && name == step) {
                                Some((_, _, code)) => Some(self.enter(*code, &mut [], &value, 0, span)?),
                                None => None,
                            },
                            found => found,
                        },
                        _ => None,
                    };
                    let Some(next) = next else { return unsupported(span, "this `expose`") };
                    value = next;
                }
                value
            }
        }))
    }

    /// `items[1..<4]`
    fn part_of_list(&mut self, value: &Value<'a>, start: Option<Value<'a>>, end: Option<Value<'a>>, inclusive: bool, span: Span) -> Eval<'a> {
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

    /// `Int.max`, `Int.parse(...)` and so on.
    fn built_in(&mut self, first: &str, name: &str, arg: Value<'a>, span: Span) -> Eval<'a> {
        let sized = SIZED.iter().find(|(n, ..)| *n == first);
        let present = |value: Option<Value<'a>>| Ok(value.unwrap_or(Value::None));
        match (first, name, arg) {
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

    // ------------------------------------------------------------ Calls

    pub fn call_value(&mut self, function: &Value<'a>, mut args: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        self.call_with(function, &mut args, span)
    }

    /// As `call_value`, but takes the arguments out of where they are.
    fn call_with(&mut self, function: &Value<'a>, args: &mut [Value<'a>], span: Span) -> Eval<'a> {
        let Value::Func(function) = function else { return unsupported(span, "this call") };
        // The variable that holds it can get another one while it runs.
        let function = function.clone();
        match &*function {
            Func::Closure { code, held, kinds } => self.enter(*code, args, held.as_ptr(), *kinds, span),
            Func::Declared(id, this) => self.call_declared(*id, this.as_ref(), args, 0, span),
            Func::Joined(first, next) => {
                self.guard_stack(span)?;
                let value = self.call_with(first, args, span)?;
                // A function that takes nothing ignores it.
                self.call_value(next, vec![value], span)
            }
            Func::Partial(function, value) => {
                self.guard_stack(span)?;
                let args = std::iter::once(value.clone()).chain(args.iter_mut().map(taken)).collect();
                self.call_value(function, args, span)
            }
            Func::Library(function, this, ty) => {
                let args = args.iter_mut().map(taken).collect();
                self.call_library(&function.group, &function.name, this.clone(), args, *ty, span)
            }
        }
    }

    pub fn guard_stack(&self, span: Span) -> Eval<'a, ()> {
        self.go_on()?;
        if stack_address() < self.stack_limit {
            return crash(span, "functions call each other too deeply; is there an end to it?");
        }
        Ok(())
    }

    pub fn call_declared(&mut self, id: usize, this: Option<&Value<'a>>, args: &mut [Value<'a>], kinds: Kinds, span: Span) -> Eval<'a> {
        let info = &self.program.functions[id];
        if info.foreign.is_some() {
            self.guard_stack(span)?;
            return self.call_foreign(id, args, span);
        }
        let Some(code) = info.code else { return unsupported(span, "this function") };
        if let Some(when) = info.action {
            self.guard_stack(span)?;
            return self.action(&info.name, when, code, this, args, span);
        }
        let this = this.map_or(std::ptr::null(), std::ptr::from_ref);
        let Some(most) = info.memo else { return self.enter(code, args, this, kinds, span) };
        // SAFETY: it comes from a reference that is still there.
        let own = unsafe { this.as_ref() };
        let key = Value::Tuple(parts(own.into_iter().chain(&*args).cloned().chain([Value::Int(kinds.into())]).collect()));
        if let Some(found) = self.memos.entry(id).or_default().found.get(&key) {
            return Ok(found.clone());
        }
        let value = self.enter(code, args, this, kinds, span)?;
        self.memos.entry(id).or_default().add(key, value.clone(), most);
        Ok(value)
    }

    fn call_foreign(&mut self, id: usize, args: &[Value<'a>], span: Span) -> Eval<'a> {
        let program = self.program;
        let info = &program.functions[id];
        let Some(from) = &info.foreign else { return unsupported(span, "this function") };
        let name = &info.name;
        let wanted = || crate::foreign::Wanted { library: from.library.as_deref(), decl: &from.decl, params: from.params.iter().collect(), result: &from.result };
        // C code may print too, or end the program.
        let _ = self.out.lock().unwrap_or_else(|e| e.into_inner()).flush();
        let wrong = |problem: String| crash(span, format!("`{name}` cannot be used: {problem}"));
        let mut call = match self.foreign.prepare(id, &program.types, wanted, args) {
            Ok(call) => call,
            Err(problem) => return wrong(problem),
        };
        let outer = std::mem::replace(&mut self.foreign_at, span);
        if crate::check::has_attribute(&from.decl, "blocking") && !self.is_alone() {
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

    /// The `Date` with these numbers.
    fn make_date(&mut self, [year, month, day]: [i64; 3], span: Span) -> Eval<'a> {
        let small = |n: i64| u32::try_from(n).unwrap_or(0);
        if !crate::check::is_real_date(small(year), small(month), small(day)) || !(1..=9999).contains(&year) {
            return crash(span, format!("there is no date {year}-{month}-{day}"));
        }
        Ok(Value::Date(to_days(year, month, day)))
    }

    /// A `data` value from all its fields.
    fn make_data(&mut self, id: usize, fields: Vec<Value<'a>>) -> Eval<'a> {
        let value = Value::Data(id, parts(fields));
        self.must_keep_rules(&value)?;
        Ok(value)
    }

    // ------------------------------------------------------------ Entities

    fn create(&mut self, id: usize, mut fields: Vec<Value<'a>>, span: Span) -> Eval<'a> {
        for i in 0..self.program.shapes.get(&id).map_or(0, |s| s.body.len()) {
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
        });
        if info.is_store {
            entity.owner.set(key(&entity));
            self.stores.retain(|s| s.strong_count() > 0);
            self.stores.push(Rc::downgrade(&entity));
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
        match &self.program.shapes[&id].body[i] {
            Start::Code(code) => self.run_code(*code),
            Start::Default(ty) => Value::default_of(ty).map_or_else(|| unsupported(Span::default(), "a value of this type"), Ok),
        }
    }

    /// The default of a field in a header, or in a variant's.
    pub fn header_default(&mut self, id: usize, variant: Option<usize>, field: usize) -> Eval<'a> {
        match self.program.defaults.get(&(id, variant)).and_then(|all| all[field]) {
            Some(code) => self.run_code(code),
            None => crash(Span::default(), "a default is missing; this is a bug in Sorrel"),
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

    fn action(&mut self, name: &str, when: Option<CodeId>, code: CodeId, this: Option<&Value<'a>>, args: &mut [Value<'a>], span: Span) -> Eval<'a> {
        let own = this.map_or(std::ptr::null(), std::ptr::from_ref);
        if let Some(Value::Entity(this)) = this
            && this.removed.get()
        {
            let message = format!("this `{}` was removed", self.program.types[this.ty].name);
            return self.failure("NotAllowed", message);
        }
        if let Some(when) = when
            && !self.enter(when, args, own, 0, span)?.is_true()
        {
            return self.failure("NotAllowed", format!("`{name}` is not allowed now"));
        }
        self.marks.push(Mark { start: self.log.len(), saved: HashSet::new() });
        let mut result = self.enter(code, args, own, 0, span);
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
            Err(_) => self.undo(),
            Ok(_) => {}
        }
        self.marks.pop();
        if self.marks.is_empty() {
            self.log.clear();
        }
        result
    }

    /// Undoes everything since the innermost running action started.
    fn undo(&mut self) {
        let start = self.marks.last().map_or(0, |m| m.start);
        while self.log.len() > start {
            match self.log.pop() {
                Some(Change::Field(entity, field, old)) => entity.fields.borrow_mut()[field] = old,
                Some(Change::Added(store, table, item)) => {
                    let mut tables = store.tables.borrow_mut();
                    let items = Arc::make_mut(&mut tables[table]);
                    if let Some(i) = position(items, &item) {
                        items.remove(i);
                    }
                    item.stored.set(false);
                    item.owner.set(0);
                }
                Some(Change::Removed(store, table, index, item)) => {
                    Arc::make_mut(&mut store.tables.borrow_mut()[table]).insert(index, Value::Entity(item.clone()));
                    item.stored.set(true);
                    item.removed.set(false);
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
        for rule in program.data_rules.get(id).into_iter().flatten() {
            if !self.enter(rule.code, &mut [], value, 0, Span::default())?.is_true() {
                return Ok(Some(&rule.text));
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
    /// made of constants. Gives what is wrong, and the values of the constants.
    pub fn compute(&mut self) -> (Vec<Diag>, Vec<Option<Frozen>>) {
        // So that compiled code asks at every step whether it may go on.
        static ALWAYS: AtomicU64 = AtomicU64::new(1);
        self.stops = &ALWAYS;
        let program = self.program;
        let mut wrong = self.check_certain();
        let mut values = Vec::new();
        for (id, constant) in program.constants.iter().enumerate() {
            if !constant.is_fixed {
                values.push(None);
                continue;
            }
            self.steps.set(Some(MAX_STEPS));
            let result = self.constant(id, &constant.name, constant.span);
            values.push(result.as_ref().ok().and_then(|value| Frozen::new(value, 0)));
            match result {
                // `check_certain` reports a broken rule.
                Ok(_) | Err(Stop::Fail(_)) => {}
                Err(stop) => wrong.extend(early_problem(stop, constant.span, &format!("`{}`", constant.name))),
            }
        }
        for &(span, code) in &program.asserts {
            self.steps.set(Some(MAX_STEPS));
            if let Err(stop) = self.run_code(code) {
                wrong.extend(early_problem(stop, span, "this `assert`"));
            }
        }
        (wrong, values)
    }

    /// Makes the `data` with rules that consists of constants, to find the ones that break a rule.
    fn check_certain(&mut self) -> Vec<Diag> {
        let program = self.program;
        let mut wrong: Vec<Diag> = Vec::new();
        let mut all: Vec<_> = program.certain.iter().collect();
        // The ones inside others first, so that each mistake is reported once.
        all.sort_by_key(|(span, _)| span.end - span.start);
        for &(span, code) in all {
            if wrong.iter().any(|d| d.span.start >= span.start && d.span.end <= span.end) {
                continue;
            }
            self.steps.set(Some(MAX_STEPS));
            match self.run_code(code) {
                Err(Stop::Cancel) => wrong.extend(early_problem(Stop::Cancel, span, "this value")),
                Err(Stop::Fail(Value::Data(_, message))) => wrong.push(Diag::new(span, format!("this breaks the rule \"{}\"", message.first().map_or(String::new(), |m| self.show(m))))),
                Err(Stop::Crash(problem)) => wrong.push(*problem),
                _ => {}
            }
        }
        wrong
    }

    /// The first rule that an entity breaks, and whether its rules read other entities.
    fn broken_rule(&mut self, entity: &Rc<Entity<'a>>) -> Eval<'a, (Option<&'a str>, bool)> {
        let mut wide = false;
        let program = self.program;
        let this = Value::Entity(entity.clone());
        for rule in program.shapes.get(&entity.ty).map_or(&[][..], |s| &s.rules) {
            self.reading = Some((Rc::as_ptr(entity), false));
            let holds = self.enter(rule.code, &mut [], &this, 0, Span::default());
            wide |= self.reading.take().is_some_and(|(_, wide)| wide);
            if !holds?.is_true() {
                return Ok((Some(&rule.text), wide));
            }
        }
        Ok((None, wide))
    }

    /// `customers.add(...)` and `customers.remove(...)`
    fn table_call(&mut self, store: &Value<'a>, table: usize, adds: bool, value: Value<'a>, span: Span) -> Eval<'a> {
        let Value::Entity(store) = store else { return unsupported(span, "this table") };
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
            item.stored.set(true);
            item.owner.set(key(store));
            item.place.set(table + 1);
            self.log.push(Change::Added(store.clone(), table, item.clone()));
            return Ok(value);
        }
        let Some(index) = place else { return Ok(Value::Void) };
        self.unlink(item)?;
        Arc::make_mut(&mut store.tables.borrow_mut()[table]).remove(index);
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

/// How many calls and rounds of loops the compiler makes for one constant.
const MAX_STEPS: u32 = 1_000_000;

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

fn taken<'a>(value: &mut Value<'a>) -> Value<'a> {
    std::mem::replace(value, Value::Void)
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

/// Puts a value back together from the values that its pattern's names now hold.
fn rebuild<'a>(pattern: &crate::image::Pattern, value: &Value<'a>, names: &mut dyn Iterator<Item = Value<'a>>) -> Value<'a> {
    use crate::image::Pattern;
    let Pattern::Parts(patterns) = pattern else {
        return if let Pattern::Name = pattern { names.next().unwrap_or_else(|| value.clone()) } else { value.clone() };
    };
    let mut all = |values: &[Value<'a>]| parts(patterns.iter().zip(values).map(|(p, v)| rebuild(p, v, names)).collect());
    match value {
        Value::Tuple(parts) => Value::Tuple(all(parts)),
        Value::Data(id, parts) => Value::Data(*id, all(parts)),
        Value::Enum(id, variant, parts) => Value::Enum(*id, *variant, all(parts)),
        _ => value.clone(),
    }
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
