//! Turns a checked program into LLVM's text format, which `clang` makes into machine code.
//!
//! It covers numbers, dates, text, `data`, enums, traits, entities, actions, stores, windows, tasks, optionals, errors, lists, maps, sets, closures, constants, functions,
//! conditions, loops and a part of the library. Anything else is refused with a message, and never compiled into something that behaves differently from the
//! interpreter. Only what the program uses is compiled.
//!
//! Variables are places on the stack; LLVM turns them into registers. Every text or object that an expression gives
//! carries one reference, which its user passes on or drops. `held` lists the references to drop when code is left early.
//!
//! - A value of `data` or an enum is an object. It starts with a counter and a pointer to its kind, which knows the type.
//!   So an error that can have one of several types looks the same as an error of one type.
//! - Collections, tuples and functions are objects too. What an element of a collection is, a `Type` tells the runtime.
//! - A variable that a closure uses is not on the stack but in an object, a box, which both hold. Constants are copied.
//! - `T?` is a pointer that can be null, or else a pair: whether there is a value, and the value.
//! - A value whose type is a trait is an object that holds the value itself. Its kind tells the type, and so which function to
//!   call.
//! - A generic function is written once for all types that it is used with.
//! - A function that can fail returns a pair: the error, which is null if all went well, and the result. With tasks, all do.
//! - What changes while the program runs belongs to one thread, and there are as many of it as there are threads.

mod collections;
mod entities;
mod functions;
mod json;
mod numbers;
mod stores;
mod tasks;
mod traits;
mod views;

use crate::ast::*;
use crate::decimal::Decimal;
use crate::check::{Global, ParamInfo, Program, Target, TypeKindInfo, library};
use crate::diag::{Diag, Span};
use crate::hub::STUCK;
use crate::sources::Sources;
use crate::types::{Known, Ty, fill_errors};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

type Made<T = Val> = Result<T, Diag>;

/// Where `invar_print` puts the reason, and `invar_fail` the error.
const REASON: char = '\u{1}';

/// How many versions of generic functions one program can have.
const MAX_INSTANCES: usize = 10_000;

const RUNTIME: &str = "\
@invar_stack_end = internal thread_local global i64 0
@invar_reading = internal thread_local global ptr null
@invar_seen = internal thread_local global i64 0
@invar_cancels = external global i64
@invar_cancelled = external constant { i64, ptr }
define ptr @invar_stack_end_place() {
  ret ptr @invar_stack_end
}
define ptr @invar_reading_place() {
  ret ptr @invar_reading
}
define ptr @invar_seen_place() {
  ret ptr @invar_seen
}
declare zeroext i1 @invar_go_on()
declare zeroext i1 @invar_cleaning(i1 zeroext)
declare zeroext i1 @invar_is_task()
declare ptr @invar_scope_begin()
declare ptr @invar_scope_end(ptr, i1 zeroext, ptr, ptr)
declare ptr @invar_start_task(ptr, ptr, ptr, ptr, ptr, ptr)
declare ptr @invar_spawn(ptr, ptr, ptr, ptr, ptr, ptr)
declare ptr @invar_ui_start(ptr, ptr, ptr, ptr, ptr)
declare void @invar_task_cancel(ptr)
declare ptr @invar_task_join(ptr, ptr, ptr, ptr)
declare void @invar_channel(i64, ptr, ptr)
declare ptr @invar_send(ptr, ptr, ptr, ptr, ptr)
declare void @invar_close(ptr)
declare i32 @invar_receive(ptr, ptr, ptr)
declare ptr @invar_make_mutex(ptr, ptr)
declare void @invar_mutex_get(ptr, ptr)
declare ptr @invar_mutex_take(ptr, ptr, ptr)
declare void @invar_mutex_put(ptr, ptr, ptr)
declare void @invar_mutex_abandon(ptr)
declare ptr @invar_make_atomic(i64)
declare i64 @invar_atomic_get(ptr)
declare void @invar_atomic_set(ptr, i64)
declare zeroext i1 @invar_atomic_add(ptr, i64, ptr)
declare zeroext i1 @invar_atomic_replace(ptr, i64, i64)
declare zeroext i1 @invar_read_bytes(ptr, ptr)
declare i64 @invar_byte_count(ptr)
declare ptr @invar_sha256(ptr)
declare ptr @invar_hex(ptr)
declare ptr @invar_walk(ptr, ptr)
declare i32 @invar_start(ptr)
declare void @invar_crash(ptr) noreturn cold
declare void @invar_print(ptr, ptr)
declare void @invar_keep(ptr)
declare void @invar_drop(ptr)
declare void @invar_fail(ptr, ptr) noreturn cold
declare void @invar_crash_numbers(ptr, i64, i64, i64) noreturn cold
declare ptr @invar_make_object(ptr)
declare void @invar_add_box(ptr)
declare void @invar_forget_box(ptr)
declare ptr @invar_unique_object(ptr)
declare ptr @invar_make_list(ptr, i64)
declare ptr @invar_unique_list(ptr)
declare void @invar_list_push(ptr, ptr)
declare ptr @invar_joined(ptr, ptr)
declare ptr @invar_part(ptr, i64, i64)
declare ptr @invar_reverse(ptr)
declare ptr @invar_remove_at(ptr, i64)
declare zeroext i1 @invar_list_contains(ptr, ptr)
declare ptr @invar_sorted(ptr, ptr)
declare ptr @invar_join_list(ptr, ptr)
declare void @invar_list_free(ptr)
declare ptr @invar_list_show(ptr)
declare zeroext i1 @invar_list_equal(ptr, ptr)
declare i64 @invar_list_hash(ptr)
declare ptr @invar_split(ptr, ptr, ptr)
declare ptr @invar_split_whitespace(ptr, ptr)
declare ptr @invar_lines(ptr, ptr)
declare ptr @invar_args(ptr)
declare ptr @invar_make_map(ptr)
declare ptr @invar_unique_map(ptr)
declare void @invar_map_set(ptr, ptr, ptr)
declare ptr @invar_map_find(ptr, ptr)
declare i64 @invar_map_length(ptr)
declare ptr @invar_map_remove(ptr, ptr)
declare ptr @invar_keys(ptr, ptr)
declare ptr @invar_values(ptr, ptr)
declare ptr @invar_to_set(ptr, ptr)
declare ptr @invar_set_union(ptr, ptr)
declare ptr @invar_set_filter(ptr, ptr, i1 zeroext)
declare zeroext i1 @invar_is_subset(ptr, ptr)
declare void @invar_map_free(ptr)
declare ptr @invar_map_show(ptr)
declare zeroext i1 @invar_map_equal(ptr, ptr)
declare i64 @invar_map_hash(ptr)
declare i64 @invar_mix(i64, i64)
declare i64 @invar_hash_text(ptr)
declare i64 @invar_hash_object(ptr)
declare i32 @invar_compare_float(double, double)
declare void @invar_reads(ptr)
declare void @invar_add_entity(ptr, ptr, ptr)
declare void @invar_forget_entity(ptr)
declare void @invar_begin_action()
declare void @invar_save_field(ptr, i64, ptr)
declare i32 @invar_end_action(ptr)
declare void @invar_undo_action()
declare void @invar_table_add(ptr, i64, ptr, ptr, ptr)
declare ptr @invar_table_remove(ptr, i64, ptr)
declare ptr @invar_many(ptr, ptr, i64, i64, ptr)
declare zeroext i1 @invar_was_removed(ptr)
declare ptr @invar_entity_show(ptr)
declare zeroext i1 @invar_entity_equal(ptr, ptr)
declare i64 @invar_entity_hash(ptr)
declare zeroext i1 @invar_decimal_add(ptr, ptr, ptr)
declare zeroext i1 @invar_decimal_subtract(ptr, ptr, ptr)
declare zeroext i1 @invar_decimal_multiply(ptr, ptr, ptr)
declare zeroext i1 @invar_decimal_negate(ptr, ptr)
declare zeroext i1 @invar_decimal_round(ptr, i64, ptr)
declare zeroext i1 @invar_decimal_divide(ptr, ptr, i64, ptr)
declare zeroext i1 @invar_decimal_percent(ptr, i64, ptr)
declare zeroext i1 @invar_decimal_to_text(ptr, i64, ptr)
declare zeroext i1 @invar_decimal_parse(ptr, ptr)
declare ptr @invar_show_decimal(ptr)
declare i32 @invar_compare_decimal(ptr, ptr)
declare zeroext i1 @invar_make_date(i64, i64, i64, ptr)
declare i64 @invar_today()
declare i64 @invar_date_part(i64, i32)
declare zeroext i1 @invar_plus_days(i64, i64, ptr)
declare zeroext i1 @invar_date_parse(ptr, ptr)
declare ptr @invar_show_date(i64)
declare ptr @invar_ask_path(ptr, ptr, ptr)
declare ptr @invar_run_window(ptr, ptr, ptr, ptr, ptr)
declare void @invar_enter_view(i64)
declare void @invar_leave_view()
declare void @invar_widget(i32, i64, ptr)
declare void @invar_widget_text(i32, ptr)
declare void @invar_widget_number(i32, i64)
declare void @invar_widget_selected(i1 zeroext)
declare void @invar_widget_key(i64)
declare void @invar_widget_call(ptr, i32)
declare void @invar_widget_bind(ptr, i32, i64, i64, ptr)
declare void @invar_open_widget()
declare void @invar_close_widget()
declare ptr @invar_open_store(ptr, ptr, ptr, ptr, ptr)
declare ptr @invar_wait_until_saved(ptr)
declare void @invar_cell_int(ptr, i64)
declare void @invar_cell_float(ptr, double)
declare void @invar_cell_text(ptr, ptr)
declare zeroext i1 @invar_json_enter()
declare void @invar_json_leave()
declare void @invar_json_any_float(ptr, double)
declare ptr @invar_json_read_any_float(ptr, ptr)
declare ptr @invar_json_read_link(ptr, i64, ptr, ptr)
declare ptr @invar_json_read_id(ptr, ptr)
declare ptr @invar_json_start()
declare ptr @invar_json_finish(ptr)
declare void @invar_json_add(ptr, ptr)
declare void @invar_json_quote(ptr, ptr)
declare zeroext i1 @invar_json_float(ptr, double)
declare void @invar_json_decimal(ptr, ptr)
declare void @invar_json_date(ptr, i64)
declare void @invar_json_char(ptr, i32)
declare zeroext i1 @invar_json_list(ptr, ptr, ptr)
declare zeroext i1 @invar_json_set(ptr, ptr, ptr)
declare zeroext i1 @invar_json_map(ptr, ptr, ptr, ptr, i1 zeroext)
declare ptr @invar_json_parse(ptr, ptr)
declare void @invar_json_free(ptr)
declare zeroext i1 @invar_json_is_null(ptr)
declare ptr @invar_json_read_whole(ptr, i64, i64, ptr, ptr)
declare ptr @invar_json_read_float(ptr, ptr)
declare ptr @invar_json_read_bool(ptr, ptr)
declare ptr @invar_json_read_decimal(ptr, ptr)
declare ptr @invar_json_read_date(ptr, ptr)
declare ptr @invar_json_read_text(ptr, ptr)
declare ptr @invar_json_read_char(ptr, ptr)
declare ptr @invar_json_read_list(ptr, ptr, ptr, ptr)
declare ptr @invar_json_read_set(ptr, ptr, ptr, ptr)
declare ptr @invar_json_read_map(ptr, ptr, ptr, ptr, i1 zeroext, ptr)
declare ptr @invar_json_part(ptr, i64, i64)
declare zeroext i1 @invar_json_is_object(ptr)
declare ptr @invar_json_field(ptr, ptr)
declare ptr @invar_json_wrong(ptr, ptr)
declare ptr @invar_json_inside(ptr, ptr)
declare i64 @invar_json_variant(ptr, ptr, ptr, ptr, i64, ptr, ptr)
declare void @invar_drop_object(ptr)
declare ptr @invar_show_object(ptr)
declare zeroext i1 @invar_same_object(ptr, ptr)
declare zeroext i1 @invar_same_text(ptr, ptr)
declare ptr @invar_quote_text(ptr)
declare ptr @invar_quote_char(i32)
declare zeroext i1 @invar_parse_whole(ptr, i64, i64, ptr)
declare zeroext i1 @invar_parse_float(ptr, ptr)
declare zeroext i1 @invar_read_text(ptr, ptr)
declare zeroext i1 @invar_write_text(ptr, ptr, ptr)
declare ptr @invar_show_int(i64)
declare ptr @invar_show_unsigned(i64)
declare ptr @invar_show_float(double)
declare ptr @invar_show_bool(i1 zeroext)
declare ptr @invar_show_char(i32)
declare ptr @invar_join(ptr, i64)
declare i32 @invar_compare(ptr, ptr)
declare i64 @invar_length(ptr)
declare zeroext i1 @invar_is_empty(ptr)
declare zeroext i1 @invar_is_blank(ptr)
declare zeroext i1 @invar_contains(ptr, ptr)
declare zeroext i1 @invar_starts_with(ptr, ptr)
declare zeroext i1 @invar_ends_with(ptr, ptr)
declare ptr @invar_lowercase(ptr)
declare ptr @invar_uppercase(ptr)
declare ptr @invar_trim(ptr)
declare ptr @invar_replace(ptr, ptr, ptr)
declare ptr @llvm.frameaddress.p0(i32)
";

/// A value, as LLVM writes it.
#[derive(Clone)]
struct Val {
    ty: Ty,
    code: String,
}

impl Val {
    fn new(ty: Ty, code: impl Into<String>) -> Self {
        Val { ty, code: code.into() }
    }
    fn void() -> Self {
        Val::new(Ty::Void, "")
    }
    fn never() -> Self {
        Val::new(Ty::Never, "")
    }
}

#[derive(Clone)]
struct Local {
    name: String,
    ty: Ty,
    place: String,
    /// The object that the place is in, if a closure shares it.
    shared: Option<String>,
}

/// A reference that the running code has to drop.
#[derive(Clone)]
struct Held {
    code: String,
    /// In a variable, which may get another value.
    in_place: bool,
    /// The function that drops it.
    drop: &'static str,
    /// Not a reference, but an element of a `for var` that goes back into its list: its place in `returns`.
    back: Option<usize>,
    /// Not a reference, but something in `lates`: its place there, counted from 1.
    late: usize,
}

/// Where a `try` or `catch` takes the errors of the calls in it.
struct Handler {
    label: String,
    place: String,
    /// What was held when it started.
    held: usize,
}

/// Where a chain such as `a?.b.c` goes on if `a` is `none`.
struct Chain {
    label: String,
    held: usize,
}

/// Where the branches of an `if` or something like it come together.
struct Join {
    /// `None` if the branches give no value, or if nobody needs it.
    value: Option<(Ty, String)>,
    done: String,
}

/// What an error that leaves the code does.
#[derive(Clone, Copy, Default, PartialEq)]
enum Outcome {
    /// There can be none.
    #[default]
    Never,
    /// It ends the program.
    Ends,
    /// The function returns it.
    Returned,
}

struct Loop {
    next: String,
    end: String,
    /// What was held when it started.
    held: usize,
}

/// The function that is being written.
#[derive(Default)]
struct Body_<'a> {
    /// The stack places, which all belong at the start.
    places: String,
    code: String,
    locals: Vec<Local>,
    held: Vec<Held>,
    loops: Vec<Loop>,
    handlers: Vec<Handler>,
    chains: Vec<Chain>,
    returns: Vec<collections::Return<'a>>,
    lates: Vec<tasks::Late<'a>>,
    /// The `defer`s whose code is being written: what the code around each leaves with, and whether it cleaned up before.
    deferred: Vec<(Option<Val>, Option<String>)>,
    /// Statements describe widgets.
    in_view: bool,
    bound: Vec<views::Bound>,
    /// For a closure, what it uses from around it.
    captured: Option<Vec<functions::Capture>>,
    result: Option<Ty>,
    outcome: Outcome,
    /// What the type parameters of a generic function stand for.
    types: Known,
    /// The code so far has left, so what follows cannot run and is not written.
    ended: bool,
    /// Labels that something jumps to.
    used: HashSet<String>,
}

enum Job {
    /// A function, its name in the code, and what its type parameters stand for.
    Function(usize, String, Known),
    Constant(usize),
    /// A computed property: its place among the attached members.
    Computed(usize, usize),
    /// The functions of a kind of object: a type and its variant.
    Kind(usize, usize),
    /// What the runtime has to know about the elements of a collection.
    Type(Ty, String),
    /// As `Kind`, for a collection or tuple.
    Shape(Ty, String),
    /// A closure object for a declared function.
    Wrapper(usize),
    /// The kind of a value of a trait that holds a value of this type.
    Wrapped(Ty, String),
    View(usize),
    /// Whether an action is allowed now.
    Allowed(usize),
    /// What a store that is opened looks like in its file.
    Plan(usize),
    /// What writes and reads values of a type as JSON. In a store's file, that can have links to entities.
    Write(Ty, String),
    Read(Ty, String),
    /// The kind of a box or closure: what it holds, and the text of a closure.
    Holder(String, Vec<Ty>, Option<String>),
}

/// What a function takes and gives, without type parameters.
struct Signed {
    params: Vec<Ty>,
    result: Ty,
    fails: Vec<Ty>,
}

/// What a call can give a value for.
struct Slot<'a> {
    name: &'a str,
    /// `None` if the value keeps its own type.
    ty: Option<Ty>,
    default: Option<&'a Expr>,
}

struct Writer<'a> {
    program: &'a Program<'a>,
    sources: &'a Sources,
    globals: String,
    functions: String,
    texts: HashMap<String, usize>,
    /// The functions of LLVM that were declared.
    declared: HashSet<String>,
    jobs: Vec<Job>,
    /// The functions, properties and kinds that were asked for, by their names in the code.
    wanted: HashSet<String>,
    /// The headers of `data` types, and of the variants of enums.
    headers: HashMap<(usize, usize), &'a [Param]>,
    /// What the bodies of entities and stores declare.
    bodies: HashMap<usize, entities::Shape<'a>>,
    /// The type of each constant that was asked for.
    constants: HashMap<usize, Ty>,
    /// The number of each generic function with each set of types.
    instances: HashMap<(usize, Vec<Ty>), usize>,
    /// The types whose values became values of a trait.
    wrapped: Vec<Ty>,
    /// The functions of traits that are called, and for how many wrapped types each was written. `None` is what shows a value.
    promises: Vec<(Option<&'a Function>, usize)>,
    /// The code of each of them, by its number. It is written again if there are more types later.
    dispatchers: HashMap<usize, String>,
    /// The number of each type in the names of its `Type` and its kind.
    numbers: HashMap<Ty, usize>,
    /// The kind of function that writes the parts of a value as JSON, and that which reads them.
    json_writes: &'static str,
    json_reads: &'static str,
    /// Whether code can be cancelled.
    has_tasks: bool,
    /// The function that runs a task for each type of result, as LLVM writes it.
    runners: HashMap<String, usize>,
    /// What the type parameters of a function that is called stand for. Its defaults can mention them.
    defaults: Known,
    /// Where the `message` of the kind that is declared next is, or 0.
    message_at: String,
    /// How many fields of it are texts.
    texts_held: usize,
    /// Names that are being declared can change.
    variable: bool,
    body: Body_<'a>,
    /// The code around the closure that is being written, from the outside in.
    outer: Vec<Body_<'a>>,
    count: usize,
}

fn refuse<T>(span: Span, what: &str) -> Made<T> {
    Err(Diag::new(span, format!("{what} cannot be compiled to machine code yet")).help("build it without `--native`"))
}

fn is_signed(ty: &Ty) -> bool {
    !matches!(ty, Ty::Sized(name) if name.starts_with('U'))
}

/// Whether a program has tasks, or windows, whose handlers are tasks. Without them, its code can be simpler. This looks only for
/// the words, so it finds all.
fn has_tasks(sources: &Sources) -> bool {
    sources.modules.iter().any(|m| m.text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == "scope" || word == "ui"))
}

/// Exactly this number, and not one that was rounded for writing.
fn float(n: f64) -> String {
    format!("0x{:016X}", n.to_bits())
}

/// Writes a program for LLVM, or says what it uses that cannot be compiled yet.
pub(crate) fn write(sources: &Sources, program: &Program) -> Result<String, Diag> {
    let mut writer = Writer {
        program,
        sources,
        globals: String::new(),
        functions: String::new(),
        texts: HashMap::new(),
        declared: HashSet::new(),
        jobs: Vec::new(),
        wanted: HashSet::new(),
        headers: HashMap::new(),
        bodies: HashMap::new(),
        constants: HashMap::new(),
        instances: HashMap::new(),
        wrapped: Vec::new(),
        promises: Vec::new(),
        dispatchers: HashMap::new(),
        numbers: HashMap::new(),
        json_writes: "write",
        json_reads: "read",
        has_tasks: has_tasks(sources),
        runners: HashMap::new(),
        defaults: Known::new(),
        message_at: "0".into(),
        texts_held: 0,
        variable: false,
        body: Body_::default(),
        outer: Vec::new(),
        count: 0,
    };
    for item in sources.modules.iter().flat_map(|m| &m.file.items) {
        let (name, headers): (_, Vec<&[Param]>) = match &item.kind {
            ItemKind::Data(decl) => (&decl.name, vec![&decl.header]),
            ItemKind::Enum { name, variants, .. } => (name, variants.iter().map(|v| v.fields.as_slice()).collect()),
            ItemKind::Entity(decl) => {
                writer.note_body(&decl.name, &decl.members);
                (&decl.name, vec![&decl.header])
            }
            ItemKind::Store { name, members, .. } => {
                writer.note_body(name, members);
                (name, Vec::new())
            }
            _ => continue,
        };
        if let Some(Global::Type(id)) = program.globals.get(&name.span) {
            writer.headers.extend(headers.into_iter().enumerate().map(|(i, header)| ((*id, i), header)));
        }
    }
    let statements = sources.modules[0].file.items.iter().filter_map(|item| if let ItemKind::Stmt(stmt) = &item.kind { Some(stmt) } else { None });
    writer.body.result = Some(Ty::Void);
    writer.body.outcome = Outcome::Ends;
    for stmt in statements {
        writer.stmt(stmt)?;
    }
    writer.give_back(Val::void(), Span::default())?;
    writer.finish("void @invar_program()");
    while let Some(job) = writer.next_job()? {
        match job {
            Job::Function(id, name, types) => writer.function(id, &name, types)?,
            Job::Wrapped(ty, name) => writer.write_kind(&name, std::slice::from_ref(&ty), &[String::new()], "", -1, None)?,
            Job::View(i) => writer.view(i)?,
            Job::Allowed(id) => writer.allowed(id)?,
            Job::Plan(id) => writer.plan(id)?,
            Job::Write(ty, name) => writer.json_writer(&ty, &name)?,
            Job::Read(ty, name) => writer.json_reader(&ty, &name)?,
            Job::Constant(id) => writer.constant(id)?,
            Job::Computed(attached, i) => writer.computed(attached, i)?,
            Job::Kind(id, variant) => writer.kind(id, variant)?,
            Job::Type(ty, name) => writer.element_type(&ty, &name)?,
            Job::Shape(ty, name) => writer.shape(&ty, &name)?,
            Job::Wrapper(id) => writer.wrapper(id)?,
            Job::Holder(name, types, text) => writer.holder(&name, &types, text.as_deref())?,
        }
    }
    writer.drop_constants()?;
    Ok(format!(
        "{RUNTIME}{}{}{}\ndefine i32 @main() {{\n  %code = call i32 @invar_start(ptr @invar_program)\n  ret i32 %code\n}}\n\
        attributes #0 = {{ \"disable-tail-calls\"=\"true\" }}\n",
        writer.globals, writer.functions, writer.dispatchers.into_values().collect::<String>()
    ))
}

impl<'a> Writer<'a> {
    // ------------------------------------------------------------ Types

    /// What the checker noted about a place in the source. In a generic function, type parameters become real types.
    fn note(&self, at: Span) -> Option<Ty> {
        self.program.notes.get(&at).map(|ty| ty.fill(&self.body.types))
    }
    fn value_type(&self, at: Span) -> Option<Ty> {
        self.program.values.get(&at).map(|ty| ty.fill(&self.body.types))
    }

    fn is_trait(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Named(id) if matches!(self.program.types[*id].kind, TypeKindInfo::Trait(_)))
    }

    /// The type that a `distinct` type is made of, which looks the same.
    fn bare(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Named(id) if let TypeKindInfo::Distinct(inner) = &self.program.types[*id].kind => self.bare(inner),
            _ => ty.clone(),
        }
    }

    /// How LLVM writes a type, if it can be compiled.
    fn machine_type(&self, ty: &Ty) -> Option<String> {
        let name = match self.bare(ty) {
            Ty::Int => "i64",
            Ty::Sized(name) => match name.trim_start_matches(|c: char| !c.is_ascii_digit()) {
                "8" => "i8",
                "16" => "i16",
                "32" => "i32",
                _ => "i64",
            },
            Ty::Date => "i64",
            Ty::Decimal => numbers::DECIMAL,
            Ty::Float => "double",
            Ty::Bool => "i1",
            Ty::Char => "i32",
            Ty::Str | Ty::Errors(_) | Ty::Bytes | Ty::Scope | Ty::Atomic => "ptr",
            Ty::Sender(held) | Ty::Receiver(held) | Ty::Mutex(held) => {
                self.machine_type(&held)?;
                "ptr"
            }
            Ty::Task(result, _) => {
                self.machine_type(&result)?;
                "ptr"
            }
            Ty::Void => "void",
            // Only closures and entities hold these: the address of their code, and of other entities.
            Ty::Pointer => "ptr",
            Ty::Id(_) => "i64",
            Ty::Range => "{ i128, i128, i128 }",
            Ty::List(a) | Ty::Set(a) => {
                self.machine_type(&a).filter(|a| a != "void")?;
                "ptr"
            }
            Ty::Map(a, b) | Ty::Entry(a, b) => {
                self.machine_type(&a)?;
                self.machine_type(&b)?;
                "ptr"
            }
            Ty::Tuple(parts) => {
                parts.iter().map(|part| self.machine_type(part)).collect::<Option<Vec<_>>>()?;
                "ptr"
            }
            Ty::Func { params, result, .. } => {
                params.iter().map(|part| self.machine_type(part)).collect::<Option<Vec<_>>>()?;
                if *result != Ty::Never {
                    self.machine_type(&result)?;
                }
                "ptr"
            }
            Ty::Named(id) => match self.program.types[id] {
                crate::check::TypeInfo { kind: TypeKindInfo::Data(_) | TypeKindInfo::Enum(_) | TypeKindInfo::Trait(_) | TypeKindInfo::Entity(_), foreign: None, .. } => "ptr",
                _ => return None,
            },
            Ty::Optional(inner) => match self.machine_type(&inner)?.as_str() {
                "ptr" => "ptr",
                "void" => return None,
                inner => return Some(format!("{{ i1, {inner} }}")),
            },
            _ => return None,
        };
        Some(name.into())
    }

    fn known(&self, ty: &Ty, span: Span) -> Made<String> {
        self.machine_type(ty).map_or_else(|| refuse(span, "a value of this type"), Ok)
    }

    /// What drops a reference to a value, if it is a text or an object.
    fn dropper(&self, ty: &Ty) -> Option<&'static str> {
        match self.bare(ty) {
            Ty::Str | Ty::Bytes => Some("invar_drop"),
            Ty::Optional(inner) => self.dropper(&inner),
            Ty::Scope | Ty::Atomic | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Task(..) => Some("invar_drop_object"),
            Ty::Errors(_) | Ty::Named(_) | Ty::List(_) | Ty::Set(_) | Ty::Map(..) | Ty::Entry(..) | Ty::Tuple(_) | Ty::Func { .. } => Some("invar_drop_object"),
            _ => None,
        }
    }

    fn fields(&self, id: usize, variant: usize) -> &'a [ParamInfo] {
        match &self.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields,
            TypeKindInfo::Enum(all) => &all[variant].1,
            // What is needed to make one.
            TypeKindInfo::Entity(info) => &info.header,
            _ => &[],
        }
    }

    fn field_types(&self, id: usize, variant: usize) -> Vec<Ty> {
        self.fields(id, variant).iter().map(|f| f.ty.clone()).collect()
    }

    /// How LLVM writes an object with fields of these types.
    fn object_type(&self, types: &[Ty], span: Span) -> Made<String> {
        let mut out = "{ i64, ptr".to_string();
        for ty in types {
            let _ = write!(out, ", {}", self.known(ty, span)?);
        }
        Ok(out + " }")
    }

    /// The name of what describes a `data` type or a variant.
    fn kind_name(&mut self, id: usize, variant: usize) -> String {
        let name = format!("@k{id}.{variant}");
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::Kind(id, variant));
        }
        name
    }

    /// Makes an object, which takes over the references of its fields.
    fn object(&mut self, id: usize, variant: usize, values: &[Val], span: Span) -> Made {
        let (kind, ty) = (self.kind_name(id, variant), Ty::Named(id));
        if values.is_empty() {
            return Ok(Val::new(ty, format!("{kind}.only")));
        }
        let code = self.object_of(&kind, values, span)?;
        Ok(Val::new(ty, code))
    }

    fn object_of(&mut self, kind: &str, values: &[Val], span: Span) -> Made<String> {
        let types: Vec<Ty> = values.iter().map(|v| v.ty.clone()).collect();
        let layout = self.object_type(&types, span)?;
        let object = self.value(format!("call ptr @invar_make_object(ptr {kind})"));
        for (i, value) in values.iter().enumerate() {
            let place = self.value(format!("getelementptr {layout}, ptr {object}, i64 0, i32 {}", i + 2));
            let ty = self.known(&value.ty, span)?;
            self.line(format!("store {ty} {}, ptr {place}", value.code));
        }
        Ok(object)
    }

    /// Reads a field, without a reference of its own.
    fn field(&mut self, object: &str, types: &[Ty], i: usize, span: Span) -> Made {
        let place = self.field_place(object, types, i, span)?;
        let code = self.value(format!("load {}, ptr {place}", self.known(&types[i], span)?));
        Ok(Val::new(types[i].clone(), code))
    }

    fn field_place(&mut self, object: &str, types: &[Ty], i: usize, span: Span) -> Made<String> {
        let layout = self.object_type(types, span)?;
        Ok(self.value(format!("getelementptr {layout}, ptr {object}, i64 0, i32 {}", i + 2)))
    }

    /// Writes what the runtime has to know about a `data` type or a variant.
    fn kind(&mut self, id: usize, variant: usize) -> Made<()> {
        let (name, fields, info) = (format!("@k{id}.{variant}"), self.fields(id, variant), &self.program.types[id]);
        if let TypeKindInfo::Entity(entity) = &info.kind {
            return self.entity_kind(&name, id, entity);
        }
        let (title, named) = match &info.kind {
            TypeKindInfo::Enum(all) => (&all[variant].0, false),
            _ => (&info.name, true),
        };
        if fields.is_empty() {
            let _ = writeln!(self.globals, "{name}.only = internal constant {{ i64, ptr }} {{ i64 -1, ptr {name} }}");
            return self.write_kind(&name, &[], &[], title, id as i64, None);
        }
        let before: Vec<String> = fields.iter().enumerate().map(|(i, field)| {
            let start = if i == 0 { format!("{title}(") } else { ", ".into() };
            if named { format!("{start}{}: ", field.name) } else { start }
        }).collect();
        let types = self.field_types(id, variant);
        // Only the user of a program sees this, when it is an error.
        let message = fields.iter().position(|f| named && f.name == "message" && *f.ty.present() == Ty::Str);
        let message = message.map(|i| self.offset_of(&types, i)).transpose()?;
        self.write_kind(&name, &types, &before, ")", id as i64, message)
    }

    /// Writes the functions of a kind of object with these fields. `before` is what the text of each field follows, and `end`
    /// what follows them all.
    fn write_kind(&mut self, name: &str, types: &[Ty], before: &[String], end: &str, id: i64, message: Option<String>) -> Made<()> {
        let span = Span::default();
        self.write_counting(name, types)?;

        let mut parts = Vec::new();
        for (i, before) in before.iter().enumerate() {
            parts.push(Val::new(Ty::Str, self.text(before)));
            let value = self.field("%a", types, i, span)?;
            self.keep(&value);
            parts.push(self.show(value, true, span)?);
        }
        parts.push(Val::new(Ty::Str, self.text(end)));
        let text = self.join_text(&parts);
        self.end_with(&format!("ret ptr {text}"));
        self.finish(&format!("ptr {name}.show(ptr %a)"));

        let differ = self.fresh("differ");
        for i in 0..types.len() {
            let (a, b) = (self.field("%a", types, i, span)?, self.field("%b", types, i, span)?);
            let same = self.equal(&a, &b, span)?;
            let next = self.fresh("same");
            self.split(&same, &next, &differ);
            self.label_after_jump(&next);
        }
        self.end_with("ret i1 true");
        self.label(&differ);
        self.end_with("ret i1 false");
        self.finish(&format!("zeroext i1 {name}.equal(ptr %a, ptr %b)"));

        // The variants of an enum start differently.
        let mut hash = self.value(format!("ptrtoint ptr {name} to i64"));
        for i in 0..types.len() {
            let value = self.field("%a", types, i, span)?;
            let part = self.hash(&value, span)?;
            hash = self.value(format!("call i64 @invar_mix(i64 {hash}, i64 {part})"));
        }
        self.end_with(&format!("ret i64 {hash}"));
        self.finish(&format!("i64 {name}.hash(ptr %a)"));

        let size = self.size_of(&self.object_type(types, span)?);
        let links = self.links_of(name, types)?;
        self.message_at = message.unwrap_or_else(|| "0".into());
        self.declare_kind(name, [&format!("{name}.drop"), &format!("{name}.keep"), &format!("{name}.show"), &format!("{name}.equal"), &format!("{name}.hash")], &size, id, ["null", "null", "null", &links.0, &links.1]);
        Ok(())
    }

    /// Writes what drops the fields of an object, and what counts one more reference for each.
    fn write_counting(&mut self, name: &str, types: &[Ty]) -> Made<()> {
        for keeps in [false, true] {
            for (i, ty) in types.iter().enumerate() {
                if self.dropper(ty).is_some() {
                    let value = self.field("%a", types, i, Span::default())?;
                    if keeps { self.keep(&value) } else { self.drop_value(&value) }
                }
            }
            self.end_with("ret void");
            self.finish(&format!("void {name}.{}(ptr %a)", if keeps { "keep" } else { "drop" }));
        }
        Ok(())
    }

    fn size_of(&self, ty: &str) -> String {
        format!("ptrtoint (ptr getelementptr ({ty}, ptr null, i32 1) to i64)")
    }

    /// The address of a field as a number of bytes from the start of its object.
    fn offset_of(&self, types: &[Ty], i: usize) -> Made<String> {
        let layout = self.object_type(types, Span::default())?;
        Ok(format!("ptrtoint (ptr getelementptr ({layout}, ptr null, i64 0, i32 {}) to i64)", i + 2))
    }

    /// Writes the places of the fields that are objects or `none`, and then those of texts. Returns the name of the list, and how
    /// many are objects.
    fn links_of(&mut self, name: &str, types: &[Ty]) -> Made<(String, String)> {
        let mut places = Vec::new();
        let mut count = 0;
        for drop in ["invar_drop_object", "invar_drop"] {
            count = places.len();
            for (i, ty) in types.iter().enumerate() {
                if self.dropper(ty) == Some(drop) {
                    places.push(format!("i64 {}", self.offset_of(types, i)?));
                }
            }
        }
        self.texts_held = places.len() - count;
        if places.is_empty() {
            return Ok(("null".into(), "0".into()));
        }
        let _ = writeln!(self.globals, "{name}.links = private constant [{} x i64] [{}]", places.len(), places.join(", "));
        Ok((format!("{name}.links"), count.to_string()))
    }

    /// `functions` are those for dropping and keeping the fields, for text, for `==` and for the hash. The last list has the types of
    /// the elements of a collection, what an entity is like, and the fields that are objects.
    fn declare_kind(&mut self, name: &str, functions: [&str; 5], size: &str, id: i64, [first, second, entity, links, count]: [&str; 5]) {
        let message = std::mem::replace(&mut self.message_at, "0".into());
        let texts = std::mem::take(&mut self.texts_held);
        // The circles that an entity or box is part of are broken by emptying it.
        let (contents, start) = match name {
            _ if entity != "null" => (format!("{name}.drop"), 64),
            _ if name.starts_with("@b") => (format!("{name}.drop"), 24),
            _ => ("null".into(), 0),
        };
        let functions = functions.map(|f| format!("ptr {f}")).join(", ");
        let _ = writeln!(
            self.globals,
            "{name} = internal constant {{ ptr, ptr, ptr, ptr, ptr, i64, i64, ptr, ptr, ptr, ptr, i64, ptr, i64, i64, i64 }} {{ {functions}, i64 {size}, i64 {id}, ptr {first}, ptr {second}, ptr {entity}, ptr {links}, i64 {count}, ptr {contents}, i64 {start}, i64 {message}, i64 {texts} }}"
        );
    }

    // ------------------------------------------------------------ Optionals

    fn none(&self, ty: &Ty, span: Span) -> Made {
        let code = if self.known(ty, span)? == "ptr" { "null" } else { "zeroinitializer" };
        Ok(Val::new(ty.clone(), code))
    }

    /// Whether a `T?` has a value.
    fn is_present(&mut self, value: &Val, span: Span) -> Made<String> {
        if value.ty == Ty::None {
            return Ok("false".into());
        }
        let ty = self.known(&value.ty, span)?;
        if ty == "ptr" {
            return Ok(self.value(format!("icmp ne ptr {}, null", value.code)));
        }
        Ok(self.value(format!("extractvalue {ty} {}, 0", value.code)))
    }

    /// The value of a `T?` that has one.
    fn unwrap(&mut self, value: &Val, span: Span) -> Made {
        let Ty::Optional(inner) = &value.ty else { return Ok(value.clone()) };
        let ty = self.known(&value.ty, span)?;
        let code = if ty == "ptr" { value.code.clone() } else { self.value(format!("extractvalue {ty} {}, 1", value.code)) };
        Ok(Val::new((**inner).clone(), code))
    }

    /// The same value as another type that the checker accepts it for.
    fn convert(&mut self, value: Val, to: &Ty, span: Span) -> Made {
        if value.ty == *to || value.ty == Ty::Never {
            return Ok(value);
        }
        let ty = self.known(to, span)?;
        match (&value.ty, to) {
            (Ty::None, Ty::Optional(_)) => self.none(to, span),
            (Ty::Optional(_), Ty::Optional(inner)) => {
                let none = self.none(to, span)?;
                let place = self.spill(&none, span)?;
                let (some, done) = (self.fresh("some"), self.fresh("done"));
                let present = self.is_present(&value, span)?;
                self.split(&present, &some, &done);
                self.label_after_jump(&some);
                let value = self.unwrap(&value, span)?;
                let value = self.convert(value, inner, span)?;
                let value = self.convert(value, to, span)?;
                self.line(format!("store {ty} {}, ptr {place}", value.code));
                self.label(&done);
                Ok(Val::new(to.clone(), self.value(format!("load {ty}, ptr {place}"))))
            }
            (_, Ty::Optional(inner)) => {
                let value = self.convert(value, inner, span)?;
                if ty == "ptr" {
                    return Ok(Val::new(to.clone(), value.code));
                }
                let inner = self.known(inner, span)?;
                Ok(Val::new(to.clone(), self.value(format!("insertvalue {ty} {{ i1 true, {inner} undef }}, {inner} {}, 1", value.code))))
            }
            _ if self.is_trait(to) => self.wrap(value, to, span),
            (Ty::Tuple(from), Ty::Tuple(wanted)) => {
                let mut parts = Vec::new();
                for (i, wanted) in wanted.iter().enumerate() {
                    let part = self.field(&value.code, from, i, span)?;
                    self.keep(&part);
                    parts.push(self.convert(part, wanted, span)?);
                }
                self.drop_value(&value);
                self.tuple(to.clone(), &parts, span)
            }
            (Ty::Func { result: a, .. }, Ty::Func { result: b, .. }) if a == b || (**a == Ty::Never && **b == Ty::Void) => Ok(Val::new(to.clone(), value.code)),
            (Ty::Func { .. }, Ty::Func { .. }) => self.adapt(value, to, span),
            _ => refuse(span, "this conversion"),
        }
    }

    // ------------------------------------------------------------ Lines

    fn line(&mut self, text: impl AsRef<str>) {
        if !self.body.ended {
            let _ = writeln!(self.body.code, "  {}", text.as_ref());
        }
    }

    fn fresh(&mut self, start: &str) -> String {
        self.count += 1;
        format!("{start}{}", self.count)
    }

    /// Writes a line that gives a value.
    fn value(&mut self, text: impl AsRef<str>) -> String {
        let name = self.fresh("%v");
        self.line(format!("{name} = {}", text.as_ref()));
        name
    }

    /// Writes the last line of a function or of a branch of it.
    fn end_with(&mut self, text: &str) {
        self.line(text);
        self.body.ended = true;
    }

    fn use_label(&mut self, label: &str) {
        if !self.body.ended {
            self.body.used.insert(label.into());
        }
    }

    fn jump(&mut self, label: &str) {
        self.use_label(label);
        self.line(format!("br label %{label}"));
        self.body.ended = true;
    }

    fn split(&mut self, condition: &str, yes: &str, no: &str) {
        self.use_label(yes);
        self.use_label(no);
        self.line(format!("br i1 {condition}, label %{yes}, label %{no}"));
        self.body.ended = true;
    }

    /// Goes on at a label. If nothing jumps there, what follows cannot run either.
    fn label(&mut self, label: &str) {
        self.jump(label);
        if self.body.used.contains(label) {
            self.body.ended = false;
            let _ = writeln!(self.body.code, "{label}:");
        }
    }

    fn place(&mut self, ty: &str) -> String {
        let name = self.fresh("%p");
        let _ = writeln!(self.body.places, "  {name} = alloca {ty}");
        name
    }

    /// Adds the finished body to the program.
    fn finish(&mut self, head: &str) {
        // The checker has seen that every way through the code returns.
        self.line("unreachable");
        let Body_ { places, code, .. } = std::mem::take(&mut self.body);
        let _ = write!(self.functions, "\ndefine internal {head} #0 {{\n{places}{code}}}\n");
    }

    /// Text that is part of the program.
    fn text(&mut self, text: &str) -> String {
        let next = self.texts.len();
        let id = *self.texts.entry(text.into()).or_insert(next);
        if id == next {
            let length = text.len();
            let _ = write!(self.globals, "@text.{id} = private constant {{ i64, i64, [{length} x i8] }} {{ i64 -1, i64 {length}, [{length} x i8] c\"");
            for byte in text.bytes() {
                let _ = match byte {
                    b' '..=b'~' if byte != b'"' && byte != b'\\' => write!(self.globals, "{}", byte as char),
                    _ => write!(self.globals, "\\{byte:02X}"),
                };
            }
            self.globals.push_str("\" }\n");
        }
        format!("@text.{id}")
    }

    /// The same text that the interpreter would show. It names files without the folders of whoever built the program.
    fn message(&mut self, span: Span, message: impl Into<String>) -> String {
        let text = self.sources.render_without_folders(&Diag::new(span, message));
        self.text(&text)
    }

    /// Ends the program with a message if the condition is true.
    fn crash_if(&mut self, condition: &str, span: Span, message: impl Into<String>) {
        let (bad, good) = (self.fresh("bad"), self.fresh("good"));
        let message = self.message(span, message);
        self.split(condition, &bad, &good);
        self.label_after_jump(&bad);
        self.line(format!("call void @invar_crash(ptr {message})"));
        self.line("unreachable");
        self.body.ended = true;
        self.label_after_jump(&good);
    }

    /// As `crash_if`, for a message with numbers where it has `\u{1}` and `\u{2}`.
    fn crash_with(&mut self, condition: &str, span: Span, message: &str, a: &str, b: &str) {
        self.crash_with_three(condition, span, message, [a, b, "0"]);
    }

    fn crash_with_three(&mut self, condition: &str, span: Span, message: &str, [a, b, c]: [&str; 3]) {
        let (bad, good) = (self.fresh("bad"), self.fresh("good"));
        let message = self.message(span, message);
        self.split(condition, &bad, &good);
        self.label_after_jump(&bad);
        self.line(format!("call void @invar_crash_numbers(ptr {message}, i64 {a}, i64 {b}, i64 {c})"));
        self.end_with("unreachable");
        self.label_after_jump(&good);
    }

    /// As `label`, where the code before it has always left.
    fn label_after_jump(&mut self, label: &str) {
        self.body.ended = true;
        self.label(label);
    }

    // ------------------------------------------------------------ References

    fn hold(&mut self, value: &Val) {
        if let Some(drop) = self.dropper(&value.ty) {
            self.body.held.push(Held { code: value.code.clone(), in_place: false, drop, back: None, late: 0 });
        }
    }

    /// Takes a value that `hold` was called for, when nothing newer is held.
    fn let_go(&mut self, value: &Val) {
        if self.dropper(&value.ty).is_some() {
            self.body.held.pop();
        }
    }

    fn drop_value(&mut self, value: &Val) {
        if let Some(drop) = self.dropper(&value.ty) {
            self.line(format!("call void @{drop}(ptr {})", value.code));
        }
    }

    fn keep(&mut self, value: &Val) {
        if self.dropper(&value.ty).is_some() {
            self.line(format!("call void @invar_keep(ptr {})", value.code));
        }
    }

    /// Drops what came to be held after the first `size`, but remembers it for the other ways out.
    fn leave(&mut self, size: usize) -> Made<()> {
        self.leave_with(size, None)
    }

    /// As `leave`, for code that leaves with a value or error, which it has a reference to.
    fn leave_with(&mut self, size: usize, pending: Option<&Val>) -> Made<()> {
        if self.body.ended {
            return Ok(());
        }
        let all = self.body.held.clone();
        for (i, Held { code, in_place, drop, back, late }) in all.iter().cloned().enumerate().skip(size).rev() {
            // Code that runs here can leave too, and then only the rest is left to drop.
            self.body.held.truncate(i);
            if let Some(back) = back {
                self.put_back(back)?;
                continue;
            }
            if late > 0 {
                self.end_late(late, pending)?;
                continue;
            }
            let code = if in_place { self.value(format!("load ptr, ptr {code}")) } else { code };
            self.line(format!("call void @{drop}(ptr {code})"));
        }
        self.body.held = all;
        Ok(())
    }

    /// Runs `work` with names of its own, and drops what they hold.
    fn scoped<T>(&mut self, work: impl FnOnce(&mut Self) -> Made<T>) -> Made<T> {
        let (locals, held) = (self.body.locals.len(), self.body.held.len());
        let result = work(self)?;
        self.leave(held)?;
        self.body.locals.truncate(locals);
        self.body.held.truncate(held);
        Ok(result)
    }

    /// Makes a name, which takes over the reference. `span` is where it is declared.
    fn bind(&mut self, name: &str, value: &Val, span: Span) -> Made<()> {
        if value.ty == Ty::Never {
            return Ok(());
        }
        let ty = self.known(&value.ty, span)?;
        if ty == "void" {
            return refuse(span, "a name for nothing");
        }
        let (place, shared) = if self.variable && self.program.shared.contains(&span) {
            let kind = self.box_name(&value.ty);
            let object = self.object_of(&kind, &[Val::new(Ty::Int, "0"), value.clone()], span)?;
            self.line(format!("call void @invar_add_box(ptr {object})"));
            self.body.held.push(Held { code: object.clone(), in_place: false, drop: "invar_drop_object", back: None, late: 0 });
            (self.field_place(&object, &[Ty::Int, value.ty.clone()], 1, span)?, Some(object))
        } else {
            let place = self.place(&ty);
            self.line(format!("store {ty} {}, ptr {place}", value.code));
            self.hold_place(&value.ty, &place);
            (place, None)
        };
        self.body.locals.push(Local { name: name.into(), ty: value.ty.clone(), place, shared });
        Ok(())
    }

    /// As `bind`, for a name that can change.
    fn bind_variable(&mut self, name: &str, value: &Val, span: Span) -> Made<()> {
        let outer = std::mem::replace(&mut self.variable, true);
        let result = self.bind(name, value, span);
        self.variable = outer;
        result
    }

    fn hold_place(&mut self, ty: &Ty, place: &str) {
        if let Some(drop) = self.dropper(ty) {
            self.body.held.push(Held { code: place.into(), in_place: true, drop, back: None, late: 0 });
        }
    }

    fn load(&mut self, ty: Ty, place: &str, span: Span) -> Made {
        let code = self.value(format!("load {}, ptr {place}", self.known(&ty, span)?));
        let value = Val::new(ty, code);
        self.keep(&value);
        Ok(value)
    }

    // ------------------------------------------------------------ Functions and constants

    fn function(&mut self, id: usize, name: &str, types: Known) -> Made<()> {
        let info = &self.program.functions[id];
        let at = info.decl.name.span;
        let (Some(signature), Some(body)) = (self.signature(id, &types), &info.decl.body) else { return refuse(at, "this function") };
        if let (Some((when, _)), false) = (info.action, name.ends_with(".body")) {
            return self.action(id, name, when, &signature, types);
        }
        let (fails, result) = (self.can_fail(&signature.fails), signature.result);
        self.body.types = types;
        self.body.result = Some(result.clone());
        self.body.outcome = if fails { Outcome::Returned } else { Outcome::Never };
        let mut head = Vec::new();
        if let Some(ty) = &info.owner {
            head.push(self.take_self(ty, at)?);
        }
        for (i, (ty, written)) in signature.params.iter().zip(&info.decl.params).enumerate() {
            let value = Val::new(ty.clone(), format!("%a{i}"));
            head.push(format!("{} {}", self.known(ty, written.ty.span)?, value.code));
            self.bind(&written.name.text, &value, written.ty.span)?;
        }
        let written = self.result_type(&result, fails, at)?;
        self.check_cancelled(at)?;
        match body {
            Body::Expr(value) => {
                let span = value.span;
                let value = self.expr(value)?;
                self.give_back(value, span)?;
            }
            Body::Block(block) => {
                self.block(block, false)?;
                if matches!(result, Ty::Void | Ty::Never) {
                    self.give_back(Val::void(), at)?;
                }
            }
        }
        self.finish(&format!("{written} {name}({})", head.join(", ")));
        Ok(())
    }

    /// Writes the parameter for `self`, which takes over the reference.
    fn take_self(&mut self, ty: &Ty, span: Span) -> Made<String> {
        let written = self.known(ty, span)?;
        self.bind("self", &Val::new(ty.clone(), "%self"), span)?;
        Ok(format!("{written} %self"))
    }

    fn computed(&mut self, attached: usize, i: usize) -> Made<()> {
        let owner = &self.program.attached[attached];
        let computed = &owner.computed[i];
        self.body.result = Some(computed.ty.clone());
        let fails = self.can_fail(&[]);
        self.body.outcome = if fails { Outcome::Returned } else { Outcome::Never };
        let head = self.take_self(&owner.ty, computed.name.span)?;
        let result = self.result_type(&computed.ty, fails, computed.name.span)?;
        let value = self.expr(computed.value)?;
        self.give_back(value, computed.value.span)?;
        self.finish(&format!("{result} @m{attached}.{i}({head})"));
        Ok(())
    }

    /// What a function returns. With errors, that is also the error.
    fn result_type(&self, result: &Ty, fails: bool, span: Span) -> Made<String> {
        let ty = if *result == Ty::Never { "void".into() } else { self.known(result, span)? };
        Ok(match ty.as_str() {
            _ if !fails => ty,
            "void" => "ptr".into(),
            _ => format!("{{ ptr, {ty} }}"),
        })
    }

    /// Returns from the function.
    fn give_back(&mut self, value: Val, span: Span) -> Made<()> {
        let result = self.body.result.clone().unwrap_or(Ty::Void);
        let fails = self.body.outcome == Outcome::Returned;
        if matches!(result, Ty::Void | Ty::Never) {
            self.drop_value(&value);
            self.leave_deferred();
            self.leave(0)?;
            self.line(if fails { "ret ptr null" } else { "ret void" });
        } else {
            let value = self.convert(value, &result, span)?;
            self.leave_deferred();
            self.leave_with(0, Some(&value))?;
            let ty = self.known(&result, span)?;
            if fails {
                let both = self.value(format!("insertvalue {{ ptr, {ty} }} {{ ptr null, {ty} undef }}, {ty} {}, 1", value.code));
                self.line(format!("ret {{ ptr, {ty} }} {both}"));
            } else {
                self.line(format!("ret {ty} {}", value.code));
            }
        }
        self.body.ended = true;
        Ok(())
    }

    /// Leaves the function with an error, as `fail` and `try` do.
    fn fail_with(&mut self, error: Val, span: Span) -> Made<()> {
        self.fail_as(error, None, span)
    }

    /// As `fail_with`. `problem` is what to say if the error ends the program, where that is not about `span`.
    fn fail_as(&mut self, error: Val, problem: Option<&str>, span: Span) -> Made<()> {
        self.leave_deferred();
        match self.body.outcome {
            _ if self.body.ended => {}
            Outcome::Never => return refuse(span, "an error here"),
            Outcome::Ends => {
                if self.body.held.iter().any(|h| h.late > 0) {
                    self.leave_with(0, Some(&error))?;
                }
                if error.code != "@invar_cancelled" {
                    let error = self.show(error, false, span)?;
                    let here = self.message(span, format!("the program failed with {REASON}"));
                    self.line(format!("call void @invar_fail(ptr {}, ptr {})", error.code, problem.unwrap_or(&here)));
                }
                self.line("unreachable");
            }
            Outcome::Returned => {
                self.leave_with(0, Some(&error))?;
                let result = self.body.result.clone().unwrap_or(Ty::Void);
                let ty = self.result_type(&result, true, span)?;
                if ty == "ptr" {
                    self.line(format!("ret ptr {}", error.code));
                } else {
                    let both = self.value(format!("insertvalue {ty} zeroinitializer, ptr {}, 0", error.code));
                    self.line(format!("ret {ty} {both}"));
                }
            }
        }
        self.body.ended = true;
        Ok(())
    }

    /// Takes the error of a call to the `try` or `catch` around it.
    fn raise(&mut self, error: &str, span: Span) -> Made<()> {
        let Some(Handler { label, place, held }) = self.body.handlers.last() else { return refuse(span, "an error here") };
        let (label, place, held) = (label.clone(), place.clone(), *held);
        self.leave_with(held, Some(&Val::new(Ty::Errors(Vec::new()), error)))?;
        self.line(format!("store ptr {error}, ptr {place}"));
        self.jump(&label);
        Ok(())
    }

    /// Writes code whose errors go to a handler, which is written next. Returns its value, the handler's label and the place
    /// of the error.
    fn with_handler(&mut self, value: &'a Expr) -> Made<(Val, String, String)> {
        let (label, place) = (self.fresh("caught"), self.place("ptr"));
        self.body.handlers.push(Handler { label: label.clone(), place: place.clone(), held: self.body.held.len() });
        let value = self.expr(value);
        self.body.handlers.pop();
        Ok((value?, label, place))
    }

    /// Works out a constant and remembers it.
    fn constant(&mut self, id: usize) -> Made<()> {
        let value = self.program.constants[id];
        self.line(format!("store i8 1, ptr @c{id}.state"));
        let was_cleaning = if self.has_tasks { Some(self.value("call zeroext i1 @invar_cleaning(i1 zeroext true)")) } else { None };
        let made = self.expr(value)?;
        let wanted = self.program.constant_types.get(id).cloned().unwrap_or(Ty::Unknown);
        let made = self.convert(made, &wanted, value.span)?;
        let ty = self.known(&wanted, value.span)?;
        self.line(format!("store {ty} {}, ptr @c{id}", made.code));
        if let Some(was_cleaning) = was_cleaning {
            self.line(format!("call zeroext i1 @invar_cleaning(i1 zeroext {was_cleaning})"));
        }
        self.line(format!("store i8 2, ptr @c{id}.state"));
        self.give_back(Val::void(), value.span)?;
        self.finish(&format!("void @c{id}.make()"));
        Ok(())
    }

    /// Reads a constant. It gets its value when it is first used.
    fn read_constant(&mut self, id: usize, name: &str, span: Span) -> Made {
        let ty = match self.constants.get(&id) {
            Some(ty) => ty.clone(),
            None => {
                let ty = self.program.constant_types.get(id).cloned().unwrap_or(Ty::Unknown);
                let written = self.known(&ty, span)?;
                let _ = writeln!(self.globals, "@c{id} = internal thread_local global {written} zeroinitializer\n@c{id}.state = internal thread_local global i8 0");
                self.constants.insert(id, ty.clone());
                self.jobs.push(Job::Constant(id));
                ty
            }
        };
        let (make, ready) = (self.fresh("make"), self.fresh("ready"));
        let state = self.value(format!("load i8, ptr @c{id}.state"));
        let done = self.value(format!("icmp eq i8 {state}, 2"));
        self.split(&done, &ready, &make);
        self.label_after_jump(&make);
        let running = self.value(format!("icmp eq i8 {state}, 1"));
        self.crash_if(&running, span, format!("the constant `{name}` needs its own value"));
        self.guard_constant(&ty, name, span);
        self.line(format!("call void @c{id}.make()"));
        self.label(&ready);
        self.load(ty, &format!("@c{id}"), span)
    }

    // ------------------------------------------------------------ Statements

    /// Writes a block. Without `wanted`, the value of its last statement is dropped.
    fn block(&mut self, block: &'a Block, wanted: bool) -> Made {
        self.scoped(|w| {
            let mut result = Val::void();
            for (i, stmt) in block.stmts.iter().enumerate() {
                match &stmt.kind {
                    StmtKind::Expr(value) if wanted && i + 1 == block.stmts.len() => result = w.expr(value)?,
                    _ => w.stmt(stmt)?,
                }
            }
            Ok(if w.body.ended { Val::never() } else { result })
        })
    }

    fn stmt(&mut self, stmt: &'a Stmt) -> Made<()> {
        match &stmt.kind {
            StmtKind::Expr(value) => self.run(value),
            StmtKind::Declare { names, value: Some(value), constant, .. } if names.len() > 1 => {
                let tuple = self.expr(value)?;
                let Ty::Tuple(types) = &tuple.ty else { return if tuple.ty == Ty::Never { Ok(()) } else { refuse(stmt.span, "this declaration") } };
                for (i, name) in names.iter().enumerate() {
                    let part = self.field(&tuple.code, types, i, name.span)?;
                    self.keep(&part);
                    if *constant { self.bind(&name.text, &part, name.span)? } else { self.bind_variable(&name.text, &part, name.span)? }
                }
                self.drop_value(&tuple);
                Ok(())
            }
            StmtKind::Declare { ty, names, value, constant } => {
                let [name] = names.as_slice() else { return refuse(stmt.span, "this declaration") };
                let declared = ty.as_ref().and_then(|ty| self.note(ty.span));
                let declared = declared.as_ref();
                let value = match (value, declared) {
                    (Some(value), None) => self.expr(value)?,
                    (Some(value), Some(ty)) => {
                        let span = value.span;
                        let value = self.expr(value)?;
                        self.convert(value, ty, span)?
                    }
                    (None, Some(ty)) => self.default_of(ty, stmt.span)?,
                    (None, None) => return refuse(stmt.span, "this declaration"),
                };
                if let Some(ty) = declared {
                    self.known(ty, stmt.span)?;
                }
                if *constant { self.bind(&name.text, &value, name.span) } else { self.bind_variable(&name.text, &value, name.span) }
            }
            StmtKind::Assign { place, op, value } => self.assign(place, *op, value, stmt.span),
            StmtKind::While { name, condition, body } => {
                let (test, run, end) = (self.fresh("test"), self.fresh("run"), self.fresh("end"));
                self.label(&test);
                self.scoped(|w| {
                    let held = w.body.held.len();
                    w.condition(name, condition, &run, &end)?;
                    w.check_cancelled(stmt.span)?;
                    w.loop_body(body, &test, &end, held)
                })?;
                self.jump(&test);
                self.label_after_jump(&end);
                Ok(())
            }
            StmtKind::For { variable, pattern, items, body } => match &items.kind {
                ExprKind::Range { .. } => self.for_range(pattern, items, body),
                _ => self.for_each(*variable, pattern, items, body),
            },
            StmtKind::Use { name, value, close } => {
                let value = self.expr(value)?;
                self.bind(&name.text, &value, name.span)?;
                self.defer(close);
                Ok(())
            }
            StmtKind::Defer(body) => {
                self.defer(body);
                Ok(())
            }
            StmtKind::Assert { .. } => refuse(stmt.span, "`assert`"),
            StmtKind::Scope { name, body } => self.scope(name, body, stmt.span),
            StmtKind::Widget { widget, children } => match &widget.kind {
                ExprKind::Call { function, args, .. } => self.widget(function, args, Some(children)),
                _ => self.widget(widget, &[], Some(children)),
            },
        }
    }

    /// What a variable of this type starts with if no value is given.
    fn default_of(&mut self, ty: &Ty, span: Span) -> Made {
        let code = match ty {
            Ty::Optional(_) => return self.none(ty, span),
            Ty::List(_) | Ty::Set(_) | Ty::Map(..) => return self.empty(ty, span),
            Ty::Str => self.text(""),
            Ty::Float => float(0.0),
            Ty::Decimal => "zeroinitializer".into(),
            _ => "0".into(),
        };
        self.known(ty, span)?;
        Ok(Val::new(ty.clone(), code))
    }

    /// Goes on at `yes` if a condition holds, with its value if that has a name, and otherwise at `no`.
    fn condition(&mut self, name: &'a Option<Name>, condition: &'a Expr, yes: &str, no: &str) -> Made<()> {
        let value = self.expr(condition)?;
        let Some(name) = name else {
            self.split(&value.code, yes, no);
            self.label_after_jump(yes);
            return Ok(());
        };
        if value.ty == Ty::Never {
            return Ok(());
        }
        let present = self.is_present(&value, condition.span)?;
        self.split(&present, yes, no);
        self.label_after_jump(yes);
        let value = self.unwrap(&value, condition.span)?;
        self.bind(&name.text, &value, name.span)
    }

    /// A `break` or `continue` in it drops what the body holds, and also what this round held before, such as its name.
    fn loop_body(&mut self, body: &'a Block, next: &str, end: &str, held: usize) -> Made<()> {
        self.body.loops.push(Loop { next: next.into(), end: end.into(), held });
        self.block(body, false)?;
        self.body.loops.pop();
        Ok(())
    }

    fn for_range(&mut self, pattern: &'a Pattern, items: &'a Expr, body: &'a Block) -> Made<()> {
        let ExprKind::Range { start: Some(start), end: Some(end), inclusive } = &items.kind else {
            return refuse(items.span, "a loop over anything but a range such as `1..=10`");
        };
        let name = match &pattern.kind {
            PatternKind::Any => None,
            PatternKind::Name(name) => Some(name),
            _ => return refuse(pattern.span, "this pattern"),
        };
        let (start, end) = (self.expr(start)?, self.expr(end)?);
        let (run, next, step, done) = (self.fresh("run"), self.fresh("next"), self.fresh("step"), self.fresh("end"));
        let index = self.place("i64");
        self.line(format!("store i64 {}, ptr {index}", start.code));
        let some = self.value(format!("icmp {} i64 {}, {}", if *inclusive { "sle" } else { "slt" }, start.code, end.code));
        // The last number, so that counting never goes past the largest `Int`. Without any numbers it is not used.
        let last = if *inclusive { end.code } else { self.value(format!("sub i64 {}, 1", end.code)) };
        self.split(&some, &run, &done);
        self.label_after_jump(&run);
        self.scoped(|w| {
            w.check_cancelled(pattern.span)?;
            if let Some(name) = name {
                let now = w.value(format!("load i64, ptr {index}"));
                w.bind(name, &Val::new(Ty::Int, now), pattern.span)?;
            }
            w.loop_body(body, &next, &done, w.body.held.len())
        })?;
        self.label(&next);
        let now = self.value(format!("load i64, ptr {index}"));
        let is_last = self.value(format!("icmp eq i64 {now}, {last}"));
        self.split(&is_last, &done, &step);
        self.label_after_jump(&step);
        let following = self.value(format!("add i64 {now}, 1"));
        self.line(format!("store i64 {following}, ptr {index}"));
        self.jump(&run);
        self.label_after_jump(&done);
        Ok(())
    }

    // ------------------------------------------------------------ Expressions

    /// Runs code whose value nobody needs. Its branches may give values of different types.
    fn run(&mut self, expr: &'a Expr) -> Made<()> {
        match &expr.kind {
            ExprKind::Block(block) => self.block(block, false).map(|_| ()),
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Fallback { .. } | ExprKind::Catch { .. } | ExprKind::CatchBlock { .. } => self.branches(expr, false).map(|_| ()),
            _ => {
                if self.body.in_view && self.view_expr(expr)? {
                    return Ok(());
                }
                let value = self.expr(expr)?;
                self.drop_value(&value);
                Ok(())
            }
        }
    }

    fn expr(&mut self, expr: &'a Expr) -> Made {
        let span = expr.span;
        let value = match &expr.kind {
            ExprKind::Int(text) => self.number(text, false, span)?,
            ExprKind::Float(text) => match (self.note(span), Decimal::parse(text)) {
                (Some(Ty::Float), _) => Val::new(Ty::Float, float(text.parse().unwrap_or(f64::INFINITY))),
                (Some(Ty::Decimal), Some(n)) => numbers::decimal(n),
                _ => return refuse(span, "this number"),
            },
            ExprKind::Char(c) => Val::new(Ty::Char, (*c as u32).to_string()),
            ExprKind::Bool(b) => Val::new(Ty::Bool, b.to_string()),
            ExprKind::Str(parts) => self.string(parts)?,
            ExprKind::Name(name) => {
                let value = match (self.local(name), self.program.globals.get(&span)) {
                    (None, None) if let Some(value) = self.own_field(name, span)? => value,
                    (_, Some(Global::Function(id))) => self.function_value(*id, span)?,
                    (_, Some(Global::Constant(id))) => self.read_constant(*id, name, span)?,
                    (Some((ty, place)), None) => self.load(ty, &place, span)?,
                    (None, None) if self.local("self").is_some() => {
                        let this = self.this(span)?;
                        self.part(this, name, span)?
                    }
                    _ => return refuse(span, &format!("`{name}` as a value")),
                };
                // It was checked against `none` before.
                match self.value_type(span) {
                    Some(ty) if !ty.is_optional() => self.unwrap(&value, span)?,
                    _ => value,
                }
            }
            ExprKind::Unary { op: UnaryOp::Not, value } => {
                let value = self.expr(value)?;
                Val::new(Ty::Bool, self.value(format!("xor i1 {}, true", value.code)))
            }
            ExprKind::Unary { op: UnaryOp::Negate, value } => {
                if let ExprKind::Int(text) = &value.kind {
                    return self.number(text, true, span);
                }
                let value = self.expr(value)?;
                match value.ty {
                    Ty::Float => Val::new(Ty::Float, self.value(format!("fneg double {}", value.code))),
                    Ty::Decimal => self.decimal_call("negate", &[&value], &[], span)?,
                    _ => self.arithmetic(BinaryOp::Sub, &Val::new(value.ty.clone(), "0"), &value, span)?,
                }
            }
            ExprKind::Binary { op: op @ (BinaryOp::And | BinaryOp::Or), left, right } => {
                let result = self.place("i1");
                let (more, done) = (self.fresh("more"), self.fresh("done"));
                let left = self.expr(left)?;
                self.line(format!("store i1 {}, ptr {result}", left.code));
                let (yes, no) = if *op == BinaryOp::And { (&more, &done) } else { (&done, &more) };
                self.split(&left.code, yes, no);
                self.label_after_jump(&more);
                let right = self.expr(right)?;
                self.line(format!("store i1 {}, ptr {result}", right.code));
                self.label(&done);
                Val::new(Ty::Bool, self.value(format!("load i1, ptr {result}")))
            }
            ExprKind::Binary { op, left, right } => {
                let a = self.expr(left)?;
                self.hold(&a);
                let b = self.expr(right)?;
                self.let_go(&a);
                if self.body.ended {
                    return Ok(Val::never());
                }
                match op {
                    BinaryOp::Equal | BinaryOp::NotEqual | BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual => {
                        let result = self.compare(*op, &a, &b, span)?;
                        self.drop_value(&a);
                        self.drop_value(&b);
                        result
                    }
                    _ => self.arithmetic(*op, &a, &b, span)?,
                }
            }
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Fallback { .. } | ExprKind::Catch { .. } | ExprKind::CatchBlock { .. } => self.branches(expr, true)?,
            ExprKind::Block(block) => self.block(block, true)?,
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.expr(value)?,
                    None => Val::void(),
                };
                self.give_back(value, span)?;
                Val::never()
            }
            ExprKind::Break | ExprKind::Continue => {
                let Some(Loop { next, end, held }) = self.body.loops.last() else { return refuse(span, "this in a `defer`") };
                let (to, held) = (if expr.kind == ExprKind::Break { end.clone() } else { next.clone() }, *held);
                self.leave(held)?;
                self.jump(&to);
                Val::never()
            }
            ExprKind::Call { .. } | ExprKind::Member { .. } | ExprKind::Index { .. } => self.chain(expr)?,
            ExprKind::None => Val::new(Ty::None, ""),
            ExprKind::SelfValue => self.this(span)?,
            ExprKind::Variant(name) => self.variant(span, name, &[])?,
            ExprKind::Try(value) => {
                let (value, caught, place) = self.with_handler(value)?;
                let done = self.fresh("done");
                self.jump(&done);
                self.label_after_jump(&caught);
                let error = self.value(format!("load ptr, ptr {place}"));
                self.fail_with(Val::new(Ty::Errors(Vec::new()), error), span)?;
                self.label_after_jump(&done);
                value
            }
            ExprKind::Fail(value) => {
                let error = self.expr(value)?;
                if self.known(&error.ty, value.span).is_ok_and(|ty| ty != "ptr") {
                    return refuse(value.span, "an error of this type");
                }
                self.fail_with(error, span)?;
                Val::never()
            }
            ExprKind::With { object, fields } => self.with(object, fields, span)?,
            ExprKind::List(items) => self.list(items, span)?,
            ExprKind::Map(entries) => self.map(entries, span)?,
            ExprKind::Tuple(parts) => {
                let ty = self.value_type(span).map(|ty| ty.present().clone());
                let Some(ty @ Ty::Tuple(types)) = &ty else { return refuse(span, "this tuple") };
                let pairs: Vec<_> = parts.iter().zip(types.iter().cloned().map(Some)).collect();
                match self.all(&pairs)? {
                    Some(values) => self.tuple(ty.clone(), &values, span)?,
                    None => Val::never(),
                }
            }
            ExprKind::Range { start: Some(start), end: Some(end), inclusive } => self.range(start, end, *inclusive)?,
            ExprKind::Range { .. } => return refuse(span, "a range without an end"),
            ExprKind::Closure { params, body, .. } => self.closure(params, body, span)?,
            ExprKind::Unsafe(_) => return refuse(span, "`unsafe`"),
        };
        Ok(if self.body.ended { Val::never() } else { value })
    }

    fn this(&mut self, span: Span) -> Made {
        match self.local("self") {
            Some((ty, place)) => self.load(ty, &place, span),
            None => refuse(span, "`self` here"),
        }
    }

    fn with(&mut self, object: &'a Expr, changes: &'a [(Name, Expr)], span: Span) -> Made {
        let old = self.expr(object)?;
        let Ty::Named(id) = old.ty else { return Ok(old) };
        let fields = self.fields(id, 0);
        self.hold(&old);
        let held = self.body.held.len();
        let mut values: Vec<Option<Val>> = vec![None; fields.len()];
        for (name, value) in changes {
            let Some(i) = fields.iter().position(|f| f.name == name.text) else { return refuse(name.span, "this field") };
            let new = self.expr(value)?;
            let new = self.convert(new, &fields[i].ty, value.span)?;
            self.hold(&new);
            values[i] = Some(new);
        }
        let mut all = Vec::new();
        for (i, value) in values.into_iter().enumerate() {
            all.push(match value {
                Some(value) => value,
                None => {
                    let value = self.field(&old.code, &self.field_types(id, 0), i, span)?;
                    self.keep(&value);
                    value
                }
            });
        }
        self.body.held.truncate(held);
        self.let_go(&old);
        if self.body.ended {
            return Ok(Val::never());
        }
        let new = self.object(id, 0, &all, span)?;
        self.drop_value(&old);
        Ok(new)
    }

    fn number(&mut self, text: &str, negative: bool, span: Span) -> Made {
        let sign = if negative { "-" } else { "" };
        match self.note(span).as_ref().map(Ty::present) {
            Some(Ty::Float) => match text.parse::<f64>() {
                Ok(n) => Ok(Val::new(Ty::Float, float(if negative { -n } else { n }))),
                Err(_) => refuse(span, "this number"),
            },
            Some(ty) if ty.is_whole() => match text.parse::<u64>() {
                Ok(n) => Ok(Val::new(ty.clone(), format!("{sign}{n}"))),
                Err(_) => refuse(span, "this number"),
            },
            Some(Ty::Decimal) => match text.parse::<i128>() {
                Ok(n) => Ok(numbers::decimal(Decimal::whole(if negative { -n } else { n }))),
                Err(_) => refuse(span, "this number"),
            },
            _ => refuse(span, "this number"),
        }
    }

    fn string(&mut self, parts: &'a [StrPart]) -> Made {
        if let [] | [StrPart::Text(_)] = parts {
            let text = if let [StrPart::Text(text)] = parts { text } else { "" };
            return Ok(Val::new(Ty::Str, self.text(text)));
        }
        let mut made = Vec::new();
        for part in parts {
            let text = match part {
                StrPart::Text(text) => Val::new(Ty::Str, self.text(text)),
                StrPart::Expr(value) => {
                    let span = value.span;
                    let value = self.expr(value)?;
                    self.show(value, false, span)?
                }
            };
            self.hold(&text);
            made.push(text);
        }
        for text in made.iter().rev() {
            self.let_go(text);
        }
        Ok(Val::new(Ty::Str, self.join_text(&made)))
    }

    /// One text out of several, which are dropped.
    fn join_text(&mut self, parts: &[Val]) -> String {
        let count = parts.len();
        let list = self.place(&format!("[{count} x ptr]"));
        for (i, text) in parts.iter().enumerate() {
            let place = self.value(format!("getelementptr [{count} x ptr], ptr {list}, i64 0, i64 {i}"));
            self.line(format!("store ptr {}, ptr {place}", text.code));
        }
        let result = self.value(format!("call ptr @invar_join(ptr {list}, i64 {count})"));
        for text in parts {
            self.drop_value(text);
        }
        result
    }

    /// A value as text. Inside other values, text is `quoted`.
    fn show(&mut self, value: Val, quoted: bool, span: Span) -> Made {
        let value = Val::new(self.bare(&value.ty), value.code);
        let code = match &value.ty {
            Ty::Str if !quoted => return Ok(value),
            Ty::Str => {
                let text = self.value(format!("call ptr @invar_quote_text(ptr {})", value.code));
                self.drop_value(&value);
                return Ok(Val::new(Ty::Str, text));
            }
            Ty::Bytes => {
                let text = self.value(format!("call ptr @invar_hex(ptr {})", value.code));
                self.drop_value(&value);
                return Ok(Val::new(Ty::Str, text));
            }
            Ty::Range => return Ok(Val::new(Ty::Str, self.text("a range"))),
            _ if !quoted && self.is_trait(&value.ty) => return self.show_wrapped(value, span),
            Ty::Named(_) | Ty::Errors(_) | Ty::List(_) | Ty::Set(_) | Ty::Map(..) | Ty::Entry(..) | Ty::Tuple(_) | Ty::Func { .. } | Ty::Scope | Ty::Atomic | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Task(..) => {
                self.known(&value.ty, span)?;
                let text = self.value(format!("call ptr @invar_show_object(ptr {})", value.code));
                self.drop_value(&value);
                return Ok(Val::new(Ty::Str, text));
            }
            Ty::None => return Ok(Val::new(Ty::Str, self.text("none"))),
            Ty::Optional(_) => {
                let (some, none, place) = (self.fresh("some"), self.fresh("none"), self.place("ptr"));
                let text = self.text("none");
                self.line(format!("store ptr {text}, ptr {place}"));
                let present = self.is_present(&value, span)?;
                self.split(&present, &some, &none);
                self.label_after_jump(&some);
                let inner = self.unwrap(&value, span)?;
                let inner = self.show(inner, quoted, span)?;
                self.line(format!("store ptr {}, ptr {place}", inner.code));
                self.label(&none);
                return Ok(Val::new(Ty::Str, self.value(format!("load ptr, ptr {place}"))));
            }
            // The code that follows cannot run.
            Ty::Never => return Ok(Val::new(Ty::Str, "null")),
            Ty::Int | Ty::Sized(_) | Ty::Id(_) => {
                let signed = is_signed(&value.ty);
                let wide = match self.known(&value.ty, span)?.as_str() {
                    "i64" => value.code,
                    narrow => self.value(format!("{} {narrow} {} to i64", if signed { "sext" } else { "zext" }, value.code)),
                };
                format!("call ptr @invar_show_{}(i64 {wide})", if signed { "int" } else { "unsigned" })
            }
            Ty::Float => format!("call ptr @invar_show_float(double {})", value.code),
            Ty::Date => format!("call ptr @invar_show_date(i64 {})", value.code),
            Ty::Decimal => {
                let place = self.spill(&value, span)?;
                format!("call ptr @invar_show_decimal(ptr {place})")
            }
            Ty::Bool => format!("call ptr @invar_show_bool(i1 zeroext {})", value.code),
            Ty::Char => format!("call ptr @invar_{}_char(i32 {})", if quoted { "quote" } else { "show" }, value.code),
            _ => return refuse(span, "a value of this type"),
        };
        Ok(Val::new(Ty::Str, self.value(code)))
    }

    /// Whether two values of one type are equal. They still have to be dropped.
    fn equal(&mut self, a: &Val, b: &Val, span: Span) -> Made<String> {
        let ty = self.bare(&a.ty);
        let written = self.known(&ty, span)?;
        Ok(match &ty {
            Ty::Optional(inner) if written != "ptr" => {
                let (has_a, has_b) = (self.is_present(a, span)?, self.is_present(b, span)?);
                let (a, b) = (self.unwrap(&Val::new(ty.clone(), a.code.as_str()), span)?, self.unwrap(&Val::new(ty.clone(), b.code.as_str()), span)?);
                let alike = self.equal(&Val::new((**inner).clone(), a.code), &Val::new((**inner).clone(), b.code), span)?;
                let both_or_neither = self.value(format!("icmp eq i1 {has_a}, {has_b}"));
                let absent = self.value(format!("xor i1 {has_a}, true"));
                let fits = self.value(format!("or i1 {absent}, {alike}"));
                self.value(format!("and i1 {both_or_neither}, {fits}"))
            }
            Ty::Float => self.value(format!("fcmp oeq double {}, {}", a.code, b.code)),
            Ty::Func { .. } => self.value(format!("icmp eq ptr {}, {}", a.code, b.code)),
            _ if self.is_trait(&ty) || self.entity(ty.present()).is_some() => self.value(format!("icmp eq ptr {}, {}", a.code, b.code)),
            Ty::Range | Ty::Decimal => {
                let part_type = if ty == Ty::Range { "i128" } else { "i64" };
                let mut same = "true".to_string();
                for i in 0..3 {
                    let (a, b) = (self.value(format!("extractvalue {written} {}, {i}", a.code)), self.value(format!("extractvalue {written} {}, {i}", b.code)));
                    let part = self.value(format!("icmp eq {part_type} {a}, {b}"));
                    same = self.value(format!("and i1 {same}, {part}"));
                }
                same
            }
            _ if written == "ptr" => {
                let what = if self.dropper(&ty) == Some("invar_drop") { "text" } else { "object" };
                self.value(format!("call zeroext i1 @invar_same_{what}(ptr {}, ptr {})", a.code, b.code))
            }
            _ => self.value(format!("icmp eq {written} {}, {}", a.code, b.code)),
        })
    }

    /// `==`, `<` and so on. The operands still have to be dropped.
    fn compare(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        if a.ty == Ty::Never || b.ty == Ty::Never {
            return Ok(Val::never());
        }
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
            let same = match (&a.ty, &b.ty) {
                (Ty::None, _) | (_, Ty::None) => {
                    let present = self.is_present(if a.ty == Ty::None { b } else { a }, span)?;
                    self.value(format!("xor i1 {present}, true"))
                }
                _ => {
                    let ty = if a.ty.is_optional() { a.ty.clone() } else { b.ty.clone() };
                    let (a, b) = (self.convert(a.clone(), &ty, span)?, self.convert(b.clone(), &ty, span)?);
                    self.equal(&a, &b, span)?
                }
            };
            return Ok(Val::new(Ty::Bool, if op == BinaryOp::Equal { same } else { self.value(format!("xor i1 {same}, true")) }));
        }
        let word = match op {
            BinaryOp::Less => "lt",
            BinaryOp::LessEqual => "le",
            BinaryOp::Greater => "gt",
            _ => "ge",
        };
        let ty = self.known(&a.ty, span)?;
        let code = match &a.ty {
            Ty::Float => format!("fcmp o{word} double {}, {}", a.code, b.code),
            Ty::Str => {
                let order = self.value(format!("call i32 @invar_compare(ptr {}, ptr {})", a.code, b.code));
                format!("icmp s{word} i32 {order}, 0")
            }
            Ty::Decimal => {
                let (a, b) = (self.spill(a, span)?, self.spill(b, span)?);
                let order = self.value(format!("call i32 @invar_compare_decimal(ptr {a}, ptr {b})"));
                format!("icmp s{word} i32 {order}, 0")
            }
            Ty::Int | Ty::Date | Ty::Sized(_) if is_signed(&a.ty) => format!("icmp s{word} {ty} {}, {}", a.code, b.code),
            Ty::Sized(_) | Ty::Char => format!("icmp u{word} {ty} {}, {}", a.code, b.code),
            _ => return refuse(span, "this comparison"),
        };
        Ok(Val::new(Ty::Bool, self.value(code)))
    }

    /// `+`, `-` and so on. Results that do not fit stop the program. Takes over the references of both.
    fn arithmetic(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        use BinaryOp::*;
        if a.ty == Ty::Never || b.ty == Ty::Never {
            return Ok(Val::never());
        }
        match (&a.ty, op) {
            (Ty::List(_), Add) => return Ok(Val::new(a.ty.clone(), self.value(format!("call ptr @invar_joined(ptr {}, ptr {})", a.code, b.code)))),
            (Ty::Set(_), Add) => return Ok(Val::new(a.ty.clone(), self.value(format!("call ptr @invar_set_union(ptr {}, ptr {})", a.code, b.code)))),
            (Ty::Set(_), Sub) => return Ok(Val::new(a.ty.clone(), self.value(format!("call ptr @invar_set_filter(ptr {}, ptr {}, i1 zeroext false)", a.code, b.code)))),
            _ => {}
        }
        if a.ty == Ty::Decimal || b.ty == Ty::Decimal {
            return self.decimal_arithmetic(op, a, b, span);
        }
        let (ty, x, y) = (self.known(&a.ty, span)?, &a.code, &b.code);
        if a.ty == Ty::Float {
            let word = match op {
                Add => "fadd",
                Sub => "fsub",
                Mul => "fmul",
                _ => "fdiv",
            };
            return Ok(Val::new(Ty::Float, self.value(format!("{word} double {x}, {y}"))));
        }
        if !a.ty.is_whole() {
            return refuse(span, "this calculation");
        }
        let signed = is_signed(&a.ty);
        const TOO_LARGE: &str = "the result is too large for its type";
        let code = match op {
            AddWrap => self.value(format!("add {ty} {x}, {y}")),
            SubWrap => self.value(format!("sub {ty} {x}, {y}")),
            MulWrap => self.value(format!("mul {ty} {x}, {y}")),
            Div | Rem => {
                let zero = self.value(format!("icmp eq {ty} {y}, 0"));
                self.crash_if(&zero, span, "this divides by zero");
                match (op, signed) {
                    (Div, false) => self.value(format!("udiv {ty} {x}, {y}")),
                    (_, false) => self.value(format!("urem {ty} {x}, {y}")),
                    (Div, true) => {
                        let (low, _) = a.ty.range().unwrap_or_default();
                        let lowest = self.value(format!("icmp eq {ty} {x}, {low}"));
                        let minus = self.value(format!("icmp eq {ty} {y}, -1"));
                        let both = self.value(format!("and i1 {lowest}, {minus}"));
                        self.crash_if(&both, span, TOO_LARGE);
                        self.value(format!("sdiv {ty} {x}, {y}"))
                    }
                    (_, true) => {
                        // Processors cannot divide the lowest number by -1. The rest is 0 for 1 and -1 alike.
                        let minus = self.value(format!("icmp eq {ty} {y}, -1"));
                        let by = self.value(format!("select i1 {minus}, {ty} 1, {ty} {y}"));
                        self.value(format!("srem {ty} {x}, {by}"))
                    }
                }
            }
            _ => {
                let word = match op {
                    Add => "add",
                    Sub => "sub",
                    _ => "mul",
                };
                let name = format!("@llvm.{}{word}.with.overflow.{ty}", if signed { "s" } else { "u" });
                if self.declared.insert(name.clone()) {
                    let _ = writeln!(self.globals, "declare {{ {ty}, i1 }} {name}({ty}, {ty})");
                }
                let pair = self.value(format!("call {{ {ty}, i1 }} {name}({ty} {x}, {ty} {y})"));
                let over = self.value(format!("extractvalue {{ {ty}, i1 }} {pair}, 1"));
                self.crash_if(&over, span, TOO_LARGE);
                self.value(format!("extractvalue {{ {ty}, i1 }} {pair}, 0"))
            }
        };
        Ok(Val::new(a.ty.clone(), code))
    }

    /// `if`, `match`, `??` and `catch`. Without `wanted`, the values of the branches are dropped.
    fn branches(&mut self, expr: &'a Expr, wanted: bool) -> Made {
        let span = expr.span;
        let ty = self.value_type(span).unwrap_or(Ty::Void);
        let wanted = wanted && !matches!(ty, Ty::Void | Ty::Never);
        let value = match ty {
            _ if !wanted => None,
            // Only its type matters, so nothing is ever put there.
            Ty::None => Some((Ty::None, String::new())),
            ty => {
                let written = self.known(&ty, span)?;
                let place = self.place(&written);
                Some((ty, place))
            }
        };
        let join = Join { value, done: self.fresh("done") };
        match &expr.kind {
            ExprKind::If { name, condition, then, otherwise } => {
                let (yes, no) = (self.fresh("yes"), self.fresh("no"));
                let made = self.scoped(|w| {
                    w.condition(name, condition, &yes, &no)?;
                    w.block(then, wanted)
                })?;
                self.end_branch(made, &join, then.span)?;
                self.label_after_jump(&no);
                if let Some(otherwise) = otherwise {
                    self.branch(otherwise, &join)?;
                }
                self.label(&join.done);
            }
            ExprKind::Fallback { value, fallback } => {
                let (some, none) = (self.fresh("some"), self.fresh("none"));
                let at = value.span;
                let value = self.expr(value)?;
                if value.ty != Ty::Never {
                    let present = self.is_present(&value, at)?;
                    self.split(&present, &some, &none);
                    if value.ty != Ty::None {
                        self.label_after_jump(&some);
                        let value = self.unwrap(&value, at)?;
                        self.end_branch(value, &join, at)?;
                    }
                    self.label_after_jump(&none);
                    self.branch(fallback, &join)?;
                    if value.ty == Ty::None {
                        // Never happens, but something has to be there.
                        self.label_after_jump(&some);
                        self.line("unreachable");
                        self.body.ended = true;
                    }
                }
                self.label_after_jump(&join.done);
            }
            ExprKind::Catch { value, fallback } => {
                let at = value.span;
                let (value, caught, place) = self.with_handler(value)?;
                self.end_branch(value, &join, at)?;
                self.label_after_jump(&caught);
                let error = self.value(format!("load ptr, ptr {place}"));
                self.drop_value(&Val::new(Ty::Errors(Vec::new()), error));
                self.branch(fallback, &join)?;
                self.label_after_jump(&join.done);
            }
            ExprKind::CatchBlock { value, error, body } => {
                let at = value.span;
                let (value, caught, place) = self.with_handler(value)?;
                self.end_branch(value, &join, at)?;
                self.label_after_jump(&caught);
                let found = self.value(format!("load ptr, ptr {place}"));
                let ty = self.value_type(error.span).unwrap_or(Ty::Unknown);
                let made = self.scoped(|w| {
                    w.bind(&error.text, &Val::new(ty, found), error.span)?;
                    w.block(body, wanted)
                })?;
                self.end_branch(made, &join, body.span)?;
                self.label_after_jump(&join.done);
            }
            ExprKind::Match { value, arms } => {
                let value = self.expr(value)?;
                if value.ty == Ty::Never {
                    return Ok(value);
                }
                self.known(&value.ty, span)?;
                self.hold(&value);
                for arm in arms {
                    let next = self.fresh("next");
                    let made = self.scoped(|w| {
                        let held = w.body.held.len();
                        w.pattern(&arm.pattern, &value, &next, held)?;
                        if let Some(guard) = &arm.guard {
                            let guard = w.expr(guard)?;
                            w.go_on_if(&guard.code, &next, held)?;
                        }
                        if wanted { w.expr(&arm.body) } else { w.run(&arm.body).map(|()| Val::void()) }
                    })?;
                    self.end_branch(made, &join, arm.body.span)?;
                    self.label_after_jump(&next);
                }
                let message = self.message(span, "no case matches; this is a bug in Invar");
                self.line(format!("call void @invar_crash(ptr {message})"));
                self.line("unreachable");
                self.label_after_jump(&join.done);
                self.let_go(&value);
                self.drop_value(&value);
            }
            _ => return refuse(span, "this"),
        }
        match join.value {
            _ if self.body.ended => Ok(Val::never()),
            Some((Ty::None, _)) => Ok(Val::new(Ty::None, "")),
            Some((ty, place)) => {
                let code = self.value(format!("load {}, ptr {place}", self.known(&ty, span)?));
                Ok(Val::new(ty, code))
            }
            None => Ok(Val::void()),
        }
    }

    fn branch(&mut self, expr: &'a Expr, join: &Join) -> Made<()> {
        let value = if join.value.is_some() { self.expr(expr)? } else { self.run(expr).map(|()| Val::void())? };
        self.end_branch(value, join, expr.span)
    }

    /// Puts the value of a branch where all branches put theirs, and goes on after them.
    fn end_branch(&mut self, value: Val, join: &Join, span: Span) -> Made<()> {
        match &join.value {
            _ if matches!(value.ty, Ty::Void | Ty::Never) => {}
            Some((Ty::None, _)) => {}
            Some((ty, place)) => {
                let value = self.convert(value, ty, span)?;
                let ty = self.known(ty, span)?;
                self.line(format!("store {ty} {}, ptr {place}", value.code));
            }
            None => self.drop_value(&value),
        }
        self.jump(&join.done);
        Ok(())
    }

    /// Drops what came to be held after the first `held` and jumps to `next`, unless the condition is true.
    fn go_on_if(&mut self, condition: &str, next: &str, held: usize) -> Made<()> {
        let (yes, no) = (self.fresh("fits"), self.fresh("not"));
        self.split(condition, &yes, &no);
        self.label_after_jump(&no);
        self.leave(held)?;
        self.jump(next);
        self.label_after_jump(&yes);
        Ok(())
    }

    /// Goes on if the value fits, and otherwise jumps to `next`. Names in the pattern get references of their own.
    fn pattern(&mut self, pattern: &'a Pattern, value: &Val, next: &str, held: usize) -> Made<()> {
        let span = pattern.span;
        if value.ty.is_optional() && !matches!(pattern.kind, PatternKind::Any | PatternKind::Name(_)) {
            let present = self.is_present(value, span)?;
            if matches!(&pattern.kind, PatternKind::Literal(literal) if literal.kind == ExprKind::None) {
                let absent = self.value(format!("xor i1 {present}, true"));
                self.go_on_if(&absent, next, held)?;
                return Ok(());
            }
            self.go_on_if(&present, next, held)?;
            let value = self.unwrap(value, span)?;
            return self.pattern(pattern, &value, next, held);
        }
        let mut tests = Vec::new();
        match &pattern.kind {
            PatternKind::Any => {}
            PatternKind::Name(name) => {
                // After a case for `none`, the name has a value.
                let value = match self.value_type(span) {
                    Some(ty) if !ty.is_optional() => self.unwrap(value, span)?,
                    _ => value.clone(),
                };
                self.keep(&value);
                self.bind(name, &value, span)?;
            }
            PatternKind::Literal(literal) => tests.push((BinaryOp::Equal, &**literal)),
            PatternKind::Range { start, end, inclusive } => {
                tests.push((BinaryOp::GreaterEqual, &**start));
                tests.push((if *inclusive { BinaryOp::LessEqual } else { BinaryOp::Less }, &**end));
            }
            PatternKind::Typed { ty, name } => {
                let Some(wanted) = self.note(ty.span) else { return refuse(span, "this pattern") };
                self.has_type(value, &wanted, next, held, span)?;
                self.keep(value);
                self.bind(&name.text, &Val::new(wanted.clone(), value.code.clone()), span)?;
            }
            PatternKind::Data { ty, fields } => {
                let Some(wanted @ Ty::Named(id)) = &self.note(ty.span) else { return refuse(span, "this pattern") };
                self.has_type(value, wanted, next, held, span)?;
                self.field_patterns(&self.field_types(*id, 0), fields, value, next, held)?;
            }
            PatternKind::Variant { name, fields, .. } => {
                let Ty::Named(id) = value.ty else { return refuse(span, "this pattern") };
                let TypeKindInfo::Enum(all) = &self.program.types[id].kind else { return refuse(span, "this pattern") };
                let Some(variant) = all.iter().position(|(n, _)| *n == name.text) else { return refuse(span, "this pattern") };
                let (found, wanted) = (self.kind_of(value), self.kind_name(id, variant));
                let fits = self.value(format!("icmp eq ptr {found}, {wanted}"));
                self.go_on_if(&fits, next, held)?;
                self.field_patterns(&self.field_types(id, variant), fields, value, next, held)?;
            }
            PatternKind::Tuple(parts) => {
                let Ty::Tuple(types) = &value.ty else { return refuse(span, "this pattern") };
                self.field_patterns(types, parts, value, next, held)?;
            }
            PatternKind::List { before, rest, after } => self.list_pattern(before, rest.as_ref(), after, value, next, held, span)?,
        }
        for (op, literal) in tests {
            let literal = self.expr(literal)?;
            let fits = self.compare(op, value, &literal, span)?;
            self.drop_value(&literal);
            self.go_on_if(&fits.code, next, held)?;
        }
        Ok(())
    }

    fn field_patterns(&mut self, types: &[Ty], patterns: &'a [Pattern], value: &Val, next: &str, held: usize) -> Made<()> {
        for (i, pattern) in patterns.iter().enumerate() {
            if pattern.kind != PatternKind::Any {
                let field = self.field(&value.code, types, i, pattern.span)?;
                self.pattern(pattern, &field, next, held)?;
            }
        }
        Ok(())
    }

    fn kind_of(&mut self, object: &Val) -> String {
        let place = self.value(format!("getelementptr {{ i64, ptr }}, ptr {}, i64 0, i32 1", object.code));
        self.value(format!("load ptr, ptr {place}"))
    }

    /// Jumps to `next` if an error has another type than this one. Other values always have the type they should have.
    fn has_type(&mut self, value: &Val, wanted: &Ty, next: &str, held: usize, span: Span) -> Made<()> {
        let (Ty::Errors(_), Ty::Named(id)) = (&value.ty, wanted) else { return Ok(()) };
        if self.is_trait(wanted) {
            return refuse(span, "this pattern");
        }
        self.known(wanted, span)?;
        let kind = self.kind_of(value);
        let place = self.value(format!("getelementptr {{ ptr, ptr, ptr, ptr, ptr, i64, i64 }}, ptr {kind}, i64 0, i32 6"));
        let found = self.value(format!("load i64, ptr {place}"));
        let fits = self.value(format!("icmp eq i64 {found}, {id}"));
        self.go_on_if(&fits, next, held)?;
        Ok(())
    }

    // ------------------------------------------------------------ Calls

    /// Works out arguments in the order they are written. Each goes to the place of its parameter. Gives `None` if the code
    /// has left. A default can use `this`, but none of the names here.
    fn args(&mut self, args: &'a [Arg], slots: &[Slot<'a>], this: Option<&Val>, span: Span) -> Made<Option<Vec<Val>>> {
        let mut out: Vec<Option<Val>> = vec![None; slots.len()];
        let held = self.body.held.len();
        for (i, arg) in args.iter().enumerate() {
            let place = match &arg.label {
                Some(label) => slots.iter().position(|s| s.name == label.text),
                None => Some(i),
            };
            let Some(place) = place.filter(|i| *i < slots.len()) else { return refuse(arg.value.span, "this argument") };
            let value = self.expr(&arg.value)?;
            let value = match &slots[place].ty {
                Some(ty) => self.convert(value, ty, arg.value.span)?,
                None => value,
            };
            self.hold(&value);
            out[place] = Some(value);
        }
        for (place, slot) in out.iter_mut().zip(slots) {
            if place.is_some() {
                continue;
            }
            let Some(default) = slot.default else { return refuse(span, "a missing argument") };
            let owner = match this {
                Some(this) => {
                    let written = self.known(&this.ty, span)?;
                    let place = self.place(&written);
                    self.line(format!("store {written} {}, ptr {place}", this.code));
                    Some((this.ty.clone(), place))
                }
                None => None,
            };
            let owner = owner.map(|(ty, place)| Local { name: "self".into(), ty, place, shared: None });
            let locals = std::mem::replace(&mut self.body.locals, owner.into_iter().collect());
            let types = std::mem::replace(&mut self.body.types, self.defaults.clone());
            let value = self.expr(default);
            self.body.types = types;
            self.body.locals = locals;
            let value = value?;
            let value = match &slot.ty {
                Some(ty) => self.convert(value, ty, default.span)?,
                None => value,
            };
            self.hold(&value);
            *place = Some(value);
        }
        self.body.held.truncate(held);
        Ok(if self.body.ended { None } else { Some(out.into_iter().flatten().collect()) })
    }

    /// The fields of a `data` type or variant, as a call gives them.
    fn slots(&self, id: usize, variant: usize) -> Vec<Slot<'a>> {
        let header = self.headers.get(&(id, variant)).copied().unwrap_or(&[]);
        let slot = |(i, field): (usize, &'a ParamInfo)| Slot { name: &field.name, ty: Some(field.ty.clone()), default: header.get(i).and_then(|p| p.default.as_ref()) };
        self.fields(id, variant).iter().enumerate().map(slot).collect()
    }

    fn make(&mut self, id: usize, variant: usize, args: &'a [Arg], span: Span) -> Made {
        if let (TypeKindInfo::Distinct(inner), [arg]) = (&self.program.types[id].kind, args) {
            let value = self.expr(&arg.value)?;
            let value = self.convert(value, inner, arg.value.span)?;
            return Ok(if value.ty == Ty::Never { value } else { Val::new(Ty::Named(id), value.code) });
        }
        self.known(&Ty::Named(id), span)?;
        let slots = self.slots(id, variant);
        match self.args(args, &slots, None, span)? {
            Some(values) if self.entity(&Ty::Named(id)).is_some() => self.new_entity(id, values, span),
            Some(values) => self.object(id, variant, &values, span),
            None => Ok(Val::never()),
        }
    }

    /// `.Circle(2.0)`, whose type the checker noted at `at`.
    fn variant(&mut self, at: Span, name: &Name, args: &'a [Arg]) -> Made {
        if let Some(Ty::Named(id)) = self.note(at).as_ref().map(Ty::present)
            && let TypeKindInfo::Enum(all) = &self.program.types[*id].kind
            && let Some(variant) = all.iter().position(|(n, _)| *n == name.text)
        {
            return self.make(*id, variant, args, at);
        }
        refuse(at, "this variant")
    }

    /// `a.b`, `a?.b` and `f(a)`. A `?.` skips everything that follows it in the chain.
    fn chain(&mut self, expr: &'a Expr) -> Made {
        let label = self.fresh("skip");
        self.body.chains.push(Chain { label: label.clone(), held: self.body.held.len() });
        let value = self.link(expr);
        self.body.chains.pop();
        let value = value?;
        if !self.body.used.contains(&label) {
            return Ok(value);
        }
        if matches!(value.ty, Ty::Void | Ty::Never) {
            self.label(&label);
            return Ok(if value.ty == Ty::Never { Val::new(Ty::None, "") } else { value });
        }
        let ty = value.ty.clone().optional();
        let written = self.known(&ty, expr.span)?;
        let (place, some, done) = (self.place(&written), self.fresh("some"), self.fresh("done"));
        self.label(&some);
        let value = self.convert(value, &ty, expr.span)?;
        self.line(format!("store {written} {}, ptr {place}", value.code));
        self.jump(&done);
        self.label_after_jump(&label);
        let none = self.none(&ty, expr.span)?;
        self.line(format!("store {written} {}, ptr {place}", none.code));
        self.label(&done);
        Ok(Val::new(ty, self.value(format!("load {written}, ptr {place}"))))
    }

    /// One link of a chain.
    fn link(&mut self, expr: &'a Expr) -> Made {
        match &expr.kind {
            ExprKind::Member { object, name, optional } => self.member(object, name, *optional, None, expr.span),
            ExprKind::Call { function, args, .. } => self.call(function, args, expr.span),
            ExprKind::Index { object, index } => self.index(object, index),
            _ => self.expr(expr),
        }
    }

    fn call(&mut self, function: &'a Expr, args: &'a [Arg], span: Span) -> Made {
        let name = match &function.kind {
            ExprKind::Variant(name) => return self.variant(function.span, name, args),
            ExprKind::Member { object, name, optional } => return self.member(object, name, *optional, Some(args), span),
            ExprKind::Name(name) if self.local(name).is_none() => name,
            _ => {
                let function = self.expr(function)?;
                return self.call_value(function, args, span);
            }
        };
        match self.program.globals.get(&function.span) {
            Some(Global::Function(id)) => return self.call_declared(*id, None, args, span),
            Some(Global::Type(id)) => return self.make(*id, 0, args, span),
            Some(_) => return refuse(span, "a call to a value"),
            None => {}
        }
        if self.program.targets.contains_key(&function.span) {
            let this = self.this(span)?;
            return self.call_attached(this, name, function.span, args, span);
        }
        if name == "Date" {
            return self.make_date(args, span);
        }
        if matches!(name.as_str(), "channel" | "Mutex" | "Atomic") {
            return self.make_shared(name, args, span);
        }
        if name != "print" {
            if self.program.values.contains_key(&function.span) {
                let function = self.expr(function)?;
                return self.call_value(function, args, span);
            }
            return refuse(span, &format!("`{name}`"));
        }
        let Some(args) = self.args(args, &[Slot { name: "text", ty: Some(Ty::Str), default: None }], None, span)? else { return Ok(Val::never()) };
        let problem = self.message(span, format!("cannot write the output: {REASON}"));
        self.line(format!("call void @invar_print(ptr {}, ptr {problem})", args[0].code));
        self.drop_value(&args[0]);
        Ok(Val::void())
    }

    /// Stops the program if its calls are nested too deeply.
    fn guard_stack(&mut self, span: Span) {
        let here = self.value("call ptr @llvm.frameaddress.p0(i32 0)");
        let here = self.value(format!("ptrtoint ptr {here} to i64"));
        let end = self.value("load i64, ptr @invar_stack_end");
        let deep = self.value(format!("icmp ult i64 {here}, {end}"));
        self.crash_if(&deep, span, "functions call each other too deeply; is there an end to it?");
    }

    /// What a function takes and gives when its type parameters stand for these types.
    fn signature(&self, id: usize, types: &Known) -> Option<Signed> {
        let signature = self.program.functions[id].signature.as_ref()?;
        Some(Signed {
            params: signature.params.iter().map(|p| p.ty.fill(types)).collect(),
            result: signature.result.fill(types),
            fails: fill_errors(&signature.fails, types),
        })
    }

    /// Calls a function, which takes over the references of `this` and the arguments.
    fn call_declared(&mut self, id: usize, this: Option<Val>, args: &'a [Arg], span: Span) -> Made {
        let info = &self.program.functions[id];
        let Some(written) = &info.signature else { return refuse(span, "this function") };
        if info.foreign.is_some() {
            return refuse(span, "a call to C");
        }
        let mut types = Known::new();
        for (name, _) in &written.generics {
            let Some(ty) = self.program.instances.get(&span).and_then(|all| all.get(name)) else { return refuse(span, "this generic function") };
            types.insert(name.clone(), ty.fill(&self.body.types));
        }
        let Some(signature) = self.signature(id, &types) else { return refuse(span, "this function") };
        let values = self.call_args(&info.decl.params, &signature.params, &types, this.as_ref(), args, span)?;
        let Some(values) = values else { return Ok(Val::never()) };
        let values: Vec<Val> = this.into_iter().chain(values).collect();
        self.call_ready(id, &types, &values, span)
    }

    /// Works out the arguments of a declared function or one of a trait. `types` is what its type parameters stand for.
    fn call_args(&mut self, params: &'a [Param], wanted: &[Ty], types: &Known, this: Option<&Val>, args: &'a [Arg], span: Span) -> Made<Option<Vec<Val>>> {
        let slots: Vec<Slot> = params.iter().zip(wanted).map(|(p, ty)| Slot { name: &p.name.text, ty: Some(ty.clone()), default: p.default.as_ref() }).collect();
        if let Some(this) = this {
            self.hold(this);
        }
        let outer = std::mem::replace(&mut self.defaults, types.clone());
        let values = self.args(args, &slots, this, span);
        self.defaults = outer;
        let values = values?;
        if let Some(this) = this {
            self.let_go(this);
        }
        Ok(values)
    }

    /// Calls a function whose arguments, with `self` first, are worked out. It takes over their references.
    fn call_ready(&mut self, id: usize, types: &Known, values: &[Val], span: Span) -> Made {
        let Some(signature) = self.signature(id, types) else { return refuse(span, "this function") };
        let name = self.function_name(id, types, span)?;
        if self.wanted.insert(name.clone()) {
            self.jobs.push(Job::Function(id, name.clone(), types.clone()));
        }
        self.guard_stack(span);
        self.call_code(&name, &signature, values, span)
    }

    /// Calls code that takes and gives what a signature says.
    fn call_code(&mut self, name: &str, signature: &Signed, values: &[Val], span: Span) -> Made {
        let mut list = Vec::new();
        for value in values {
            list.push(format!("{} {}", self.known(&value.ty, span)?, value.code));
        }
        let fails = self.can_fail(&signature.fails);
        let written = self.result_type(&signature.result, fails, span)?;
        let call = format!("call {written} {name}({})", list.join(", "));
        if fails {
            let both = self.value(call);
            return self.outcome_of(&both, &written, &signature.result, !signature.fails.is_empty(), span);
        }
        match signature.result {
            Ty::Void => self.line(call),
            Ty::Never => {
                self.line(call);
                self.end_with("unreachable");
                return Ok(Val::never());
            }
            _ => return Ok(Val::new(signature.result.clone(), self.value(call))),
        }
        Ok(Val::void())
    }

    fn function_name(&mut self, id: usize, types: &Known, span: Span) -> Made<String> {
        if types.is_empty() {
            return Ok(format!("@f{id}"));
        }
        let mut names: Vec<_> = types.keys().collect();
        names.sort();
        let key = (id, names.into_iter().map(|name| types[name].clone()).collect());
        let next = self.instances.len();
        if next > MAX_INSTANCES {
            // Each call could use the function with a larger type than the one before.
            return refuse(span, "a generic function with this many types");
        }
        Ok(format!("@f{id}.{}", *self.instances.entry(key).or_insert(next)))
    }

    /// A call to a function that belongs to the type of `this`.
    fn call_attached(&mut self, this: Val, name: &str, at: Span, args: &'a [Arg], span: Span) -> Made {
        if this.ty == Ty::Never {
            return Ok(this);
        }
        if self.entity(&this.ty).is_some() {
            self.reads(&this);
        }
        let ty = match self.program.targets.get(&at) {
            Some(Target::Attached(ty)) => ty.clone(),
            Some(Target::Trait(function)) => return self.call_promised(this, function, args, span),
            _ => return refuse(at, &format!("`{name}`")),
        };
        match self.attached_function(&ty, name) {
            Some(id) => self.call_declared(id, Some(this), args, span),
            None => refuse(at, &format!("`{name}`")),
        }
    }

    /// The function with this name that belongs to a type.
    fn attached_function(&self, ty: &Ty, name: &str) -> Option<usize> {
        let program = self.program;
        let functions = program.attached.iter().filter(|a| a.ty == *ty).flat_map(|a| &a.functions);
        functions.copied().find(|id| program.functions[*id].decl.name.text == name)
    }

    /// A field or computed property of a value, which is dropped.
    fn part(&mut self, value: Val, name: &str, span: Span) -> Made {
        if let Some(entity) = self.entity(&value.ty) {
            self.reads(&value);
            if let Some(part) = self.entity_part(&value, entity, name, span)? {
                return Ok(part);
            }
        }
        if let Ty::Named(id) = value.ty {
            match &self.program.types[id].kind {
                TypeKindInfo::Data(fields) => {
                    if let Some(i) = fields.iter().position(|f| f.name == name) {
                        let field = self.field(&value.code, &self.field_types(id, 0), i, span)?;
                        self.keep(&field);
                        self.drop_value(&value);
                        return Ok(field);
                    }
                }
                TypeKindInfo::Distinct(inner) if name == "value" => return Ok(Val::new(inner.clone(), value.code)),
                _ => {}
            }
        }
        if let (Ty::Entry(key, held), "key" | "value") = (&value.ty, name) {
            let part = self.field(&value.code, &[(**key).clone(), (**held).clone()], usize::from(name == "value"), span)?;
            self.keep(&part);
            self.drop_value(&value);
            return Ok(part);
        }
        let ty = match self.program.targets.get(&span) {
            Some(Target::Attached(ty)) => Some(ty.clone()),
            // A part of an entity that is exposed by another one.
            _ => self.entity(&value.ty).map(|_| value.ty.clone()),
        };
        if let Some(ty) = ty {
            for (i, attached) in self.program.attached.iter().enumerate().filter(|(_, a)| a.ty == ty) {
                let Some(place) = attached.computed.iter().position(|c| c.name.text == name) else { continue };
                if self.wanted.insert(format!("@m{i}.{place}")) {
                    self.jobs.push(Job::Computed(i, place));
                }
                self.guard_stack(span);
                let result = attached.computed[place].ty.clone();
                let written = self.result_type(&result, self.has_tasks, span)?;
                let both = self.value(format!("call {written} @m{i}.{place}({} {})", self.known(&value.ty, span)?, value.code));
                return if self.has_tasks { self.outcome_of(&both, &written, &result, false, span) } else { Ok(Val::new(result, both)) };
            }
        }
        if let Some(Target::Attached(ty)) = self.program.targets.get(&span)
            && let Some(id) = self.attached_function(ty, name)
        {
            return self.bound_function(value, id, span);
        }
        refuse(span, &format!("`{name}` as a value"))
    }

    /// `Int.max`, `Shape.Circle(2.0)` or `fs.read_text(path)`, if `object` is the name of a type or module.
    fn static_member(&mut self, object: &'a Expr, name: &'a Name, args: Option<&'a [Arg]>, span: Span) -> Made<Option<Val>> {
        let ExprKind::Name(first) = &object.kind else { return Ok(None) };
        let global = self.program.globals.get(&object.span);
        if self.local(first).is_some() || matches!(global, Some(Global::Constant(_))) {
            return Ok(None);
        }
        if let Some(Global::Type(id)) = global {
            if let (Some(_), "in_memory") = (self.entity(&Ty::Named(*id)), name.text.as_str()) {
                return self.new_entity(*id, Vec::new(), span).map(Some);
            }
            if let (Some(_), "open", Some([path])) = (self.entity(&Ty::Named(*id)), name.text.as_str(), args) {
                return self.open_store(*id, &path.value, span).map(Some);
            }
            let TypeKindInfo::Enum(all) = &self.program.types[*id].kind else { return refuse(span, &format!("`{first}.{}`", name.text)) };
            let Some(variant) = all.iter().position(|(n, _)| *n == name.text) else { return refuse(span, "this variant") };
            return self.make(*id, variant, args.unwrap_or(&[]), span).map(Some);
        }
        let ty = match first.as_str() {
            "Int" => Ty::Int,
            "Float" => Ty::Float,
            "Decimal" => Ty::Decimal,
            "Date" => Ty::Date,
            _ => match crate::types::SIZED.iter().find(|(n, ..)| n == first) {
                Some((sized, ..)) => Ty::Sized(sized),
                // The checker has found it in `self`, which `values` tells. Otherwise it is a module or another type.
                None if self.program.values.contains_key(&object.span) => return Ok(None),
                None if first == "env" && name.text == "args" => {
                    let ty = Ty::List(Box::new(Ty::Str));
                    let kind = self.shape_name(&ty);
                    return Ok(Some(Val::new(ty, self.value(format!("call ptr @invar_args(ptr {kind})")))));
                }
                None if first == "ui" => return self.ui(name, args, span).map(Some),
                None if first == "hash" && name.text == "sha256" => {
                    let slot = Slot { name: "data", ty: Some(Ty::Bytes), default: None };
                    let Some(values) = self.args(args.unwrap_or(&[]), &[slot], None, span)? else { return Ok(Some(Val::never())) };
                    let hash = self.value(format!("call ptr @invar_sha256(ptr {})", values[0].code));
                    self.drop_value(&values[0]);
                    return Ok(Some(Val::new(Ty::Bytes, hash)));
                }
                None if first == "json" => return self.json(name, args, span).map(Some),
                None if first == "fs" => return self.files(name, args, span).map(Some),
                None => return refuse(span, &format!("`{first}.{}`", name.text)),
            },
        };
        let slot = |ty: Ty| [Slot { name: "value", ty: Some(ty), default: None }];
        let result = ty.clone().optional();
        let written = self.known(&result, span)?;
        let low = ty.range().map_or(0, |(low, _)| low);
        let high = ty.range().map_or(0, |(_, high)| high);
        Ok(Some(match (name.text.as_str(), args) {
            ("today", Some(_)) if ty == Ty::Date => Val::new(ty, self.value("call i64 @invar_today()")),
            ("parse", Some(args)) if matches!(ty, Ty::Date | Ty::Decimal) => {
                let Some(values) = self.args(args, &slot(Ty::Str), None, span)? else { return Ok(Some(Val::never())) };
                let inner = self.known(&ty, span)?;
                let out = self.place(&inner);
                let what = if ty == Ty::Date { "date" } else { "decimal" };
                let fits = self.value(format!("call zeroext i1 @invar_{what}_parse(ptr {}, ptr {out})", values[0].code));
                self.drop_value(&values[0]);
                self.value_if(&fits, &ty, span, |_| Ok(out))?
            }
            ("min", None) => Val::new(ty, low.to_string()),
            ("max", None) => Val::new(ty, high.to_string()),
            ("parse", Some(args)) => {
                let Some(values) = self.args(args, &slot(Ty::Str), None, span)? else { return Ok(Some(Val::never())) };
                let is_float = ty == Ty::Float;
                let out = self.place(if is_float { "double" } else { "i64" });
                let fits = self.value(match is_float {
                    true => format!("call zeroext i1 @invar_parse_float(ptr {}, ptr {out})", values[0].code),
                    false => format!("call zeroext i1 @invar_parse_whole(ptr {}, i64 {low}, i64 {high}, ptr {out})", values[0].code),
                });
                self.drop_value(&values[0]);
                let number = self.value(format!("load {}, ptr {out}", if is_float { "double" } else { "i64" }));
                let number = self.narrow(number, &ty, span)?;
                self.optional_if(&fits, number, &written, &result, span)?
            }
            ("from", Some(args)) => {
                let Some(values) = self.args(args, &slot(Ty::Int), None, span)? else { return Ok(Some(Val::never())) };
                let number = &values[0].code;
                let above = self.value(format!("icmp sge i64 {number}, {low}"));
                let below = self.value(format!("icmp sle i64 {number}, {}", high.min(i64::MAX.into())));
                let fits = self.value(format!("and i1 {above}, {below}"));
                let number = self.narrow(number.clone(), &ty, span)?;
                self.optional_if(&fits, number, &written, &result, span)?
            }
            _ => return refuse(span, &format!("`{first}.{}`", name.text)),
        }))
    }

    /// The low bits of an `i64`, as a number of this type.
    fn narrow(&mut self, number: String, ty: &Ty, span: Span) -> Made<String> {
        Ok(match self.known(ty, span)?.as_str() {
            "i64" | "double" => number,
            narrow => self.value(format!("trunc i64 {number} to {narrow}")),
        })
    }

    /// The number if the condition is true, and otherwise `none`.
    fn optional_if(&mut self, condition: &str, number: String, written: &str, result: &Ty, span: Span) -> Made {
        let inner = self.known(result.present(), span)?;
        let some = self.value(format!("insertvalue {written} {{ i1 true, {inner} undef }}, {inner} {number}, 1"));
        Ok(Val::new(result.clone(), self.value(format!("select i1 {condition}, {written} {some}, {written} zeroinitializer"))))
    }

    fn files(&mut self, name: &'a Name, args: Option<&'a [Arg]>, span: Span) -> Made {
        if let (Some(args), "walk") = (args, name.text.as_str()) {
            let Some(values) = self.args(args, &[Slot { name: "folder", ty: Some(Ty::Str), default: None }], None, span)? else { return Ok(Val::never()) };
            let ty = Ty::List(Box::new(Ty::Str));
            let kind = self.shape_name(&ty);
            let found = self.value(format!("call ptr @invar_walk(ptr {}, ptr {kind})", values[0].code));
            self.drop_value(&values[0]);
            self.hold(&Val::new(ty.clone(), found.clone()));
            self.check_cancelled(span)?;
            self.body.held.pop();
            return Ok(Val::new(ty, found));
        }
        let (Some(args), "read_text" | "read_bytes" | "write_text") = (args, name.text.as_str()) else { return refuse(span, &format!("`fs.{}`", name.text)) };
        let Some(error) = self.program.type_names.get("IoError").copied().flatten() else { return refuse(span, "`IoError`") };
        let slots = ["path", "text"].map(|name| Slot { name, ty: Some(Ty::Str), default: None });
        let reads = name.text != "write_text";
        let Some(values) = self.args(args, if reads { &slots[..1] } else { &slots }, None, span)? else { return Ok(Val::never()) };
        let out = self.place("ptr");
        let list = values.iter().map(|v| format!("ptr {}, ", v.code)).collect::<String>();
        let done = self.value(format!("call zeroext i1 @invar_{}({list}ptr {out})", name.text));
        for value in &values {
            self.drop_value(value);
        }
        let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
        self.split(&done, &fine, &failed);
        self.label_after_jump(&failed);
        let message = self.value(format!("load ptr, ptr {out}"));
        let error = self.object(error, 0, &[Val::new(Ty::Str, message)], span)?;
        self.raise(&error.code, span)?;
        self.label_after_jump(&fine);
        Ok(if reads { Val::new(if name.text == "read_text" { Ty::Str } else { Ty::Bytes }, self.value(format!("load ptr, ptr {out}"))) } else { Val::void() })
    }

    /// A property or function of a value, or of a type such as `Int`.
    fn member(&mut self, object: &'a Expr, name: &'a Name, optional: bool, args: Option<&'a [Arg]>, span: Span) -> Made {
        if let (Some(Target::Table), Some([item])) = (self.program.targets.get(&name.span), args) {
            return self.table_call(object, name.text == "add", &item.value, span);
        }
        if let Some(value) = self.static_member(object, name, args, span)? {
            return Ok(value);
        }
        let mut value = self.link(object)?;
        if value.ty == Ty::Never {
            return Ok(value);
        }
        if optional {
            let Some(Chain { label, held }) = self.body.chains.last() else { return refuse(span, "`?.` here") };
            let (label, held) = (label.clone(), *held);
            let present = self.is_present(&value, span)?;
            self.go_on_if(&present, &label, held)?;
            value = self.unwrap(&value, span)?;
        }
        if matches!(value.ty, Ty::Scope | Ty::Bytes | Ty::Atomic | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Task(..)) {
            return self.shared_call(value, &name.text, args, span);
        }
        if name.text == "saved" && args.is_some() && self.entity(&value.ty).is_some_and(|e| e.is_store) {
            return self.wait_until_saved(&value, span);
        }
        if let (Some(args), true) = (args, self.program.targets.contains_key(&name.span)) {
            return self.call_attached(value, &name.text, name.span, args, span);
        }
        let group = match value.ty {
            Ty::Str => "Text",
            Ty::Int | Ty::Sized(_) => "Whole",
            Ty::List(_) => "List",
            Ty::Map(..) => "Map",
            Ty::Set(_) => "Set",
            Ty::Range => "Range",
            Ty::Decimal => "Decimal",
            Ty::Date => "Day",
            _ => "",
        };
        let declared = library(group, &name.text).filter(|_| !self.program.targets.contains_key(&name.span));
        let Some(declared) = declared else {
            let part = self.part(value, &name.text, name.span)?;
            return match args {
                Some(args) => self.call_value(part, args, span),
                None => Ok(part),
            };
        };
        let result = match name.text.as_str() {
            // These say themselves what they give.
            _ if !matches!(group, "Text" | "Whole") => Ty::Unknown,
            "split" | "split_whitespace" | "lines" | "to_decimal" => Ty::Unknown,
            "length" => Ty::Int,
            "is_empty" | "is_blank" | "contains" | "starts_with" | "ends_with" => Ty::Bool,
            "lowercase" | "uppercase" | "trim" | "replace" => Ty::Str,
            "to_float" => Ty::Float,
            _ => return refuse(name.span, &format!("`{}`", name.text)),
        };
        if args.is_none() != crate::check::has_attribute(declared, "property") {
            return refuse(span, "a function of the library as a value");
        }
        let slots: Vec<Slot> = declared.params.iter().map(|p| Slot { name: &p.name.text, ty: None, default: None }).collect();
        self.hold(&value);
        let args = self.args(args.unwrap_or(&[]), &slots, None, span)?;
        self.let_go(&value);
        let Some(args) = args else { return Ok(Val::never()) };
        if matches!(value.ty, Ty::Decimal | Ty::Date) || name.text == "to_decimal" {
            return self.number_call(&value, &name.text, &args, span);
        }
        if result == Ty::Unknown {
            return self.collection_call(value, &name.text, args, span);
        }
        if group == "Whole" {
            let word = if is_signed(&value.ty) { "sitofp" } else { "uitofp" };
            let ty = self.known(&value.ty, span)?;
            return Ok(Val::new(result, self.value(format!("{word} {ty} {} to double", value.code))));
        }
        if name.text == "replace" {
            let empty = self.value(format!("call zeroext i1 @invar_is_empty(ptr {})", args[0].code));
            self.crash_if(&empty, span, "`replace` cannot look for empty text");
        }
        let all: Vec<&Val> = std::iter::once(&value).chain(&args).collect();
        let list = all.iter().map(|v| format!("ptr {}", v.code)).collect::<Vec<_>>().join(", ");
        let ty = if result == Ty::Bool { "zeroext i1".to_string() } else { self.known(&result, span)? };
        let code = self.value(format!("call {ty} @invar_{}({list})", name.text));
        for value in all {
            self.drop_value(value);
        }
        Ok(Val::new(result, code))
    }
}
