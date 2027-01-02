//! The type checker. It covers variables, functions, optionals, errors, data, enums and traits.
//! It also covers entities, actions, rules, stores, views, imports and parallel code. What it does not know yet is
//! recorded as skipped, never silently accepted.

mod buffers;
mod parallel;
mod saving;
mod tails;
mod upgrades;
mod views;

pub(crate) use saving::{describe_types, saved_types};
pub(crate) use upgrades::{release, rename_money};
pub(crate) use upgrades::{Source, StepExpr, Upgrades, VariantStep};
pub(crate) use views::{ViewInfo, Wants, find_widget, widget_at, widget_place};

use crate::ast::{Body as Body_, *};
use crate::decimal::Decimal;
use crate::diag::{Diag, Span};
use crate::patterns::{Pat, Shape, Shapes, uncovered};
use crate::sources::Sources;
use crate::types::{errors_type, fill_errors, Known, SIZED, SharedKind, Ty};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

/// Real parts of the language or library that the checker does not know yet.
/// The errors of the library. They are the first types, and the ones below follow.
const ERRORS: &[&str] = &["IoError", "JsonError", "NotAllowed", "RuleBroken", "StillReferenced", "TimedOut", "UiError"];
/// The places in the list of types of `Order` and `Combine`, after the built-in errors.
pub(crate) const ORDER: usize = ERRORS.len();
const COMBINE: usize = ORDER + 1;
pub(crate) const RESULT: usize = ORDER + 2;
pub(crate) const ITERATE: usize = ORDER + 3;

pub(crate) const HASH_MAP: usize = ORDER + 4;
pub(crate) const HASH_SET: usize = ORDER + 5;
pub(crate) const SORTED_MAP: usize = ORDER + 6;
pub(crate) const SORTED_SET: usize = ORDER + 7;
pub(crate) const DEQUE: usize = ORDER + 8;
pub(crate) const PRIORITY_QUEUE: usize = ORDER + 9;
pub(crate) const MULTI_MAP: usize = ORDER + 10;
pub(crate) const BAG: usize = ORDER + 11;
pub(crate) const BI_MAP: usize = ORDER + 12;
pub(crate) const BIT_SET: usize = ORDER + 13;
pub(crate) const GRID: usize = ORDER + 14;

const ADD: usize = ORDER + 15;
const SUBTRACT: usize = ORDER + 16;
const MULTIPLY: usize = ORDER + 17;

/// Traits of the library that mention the type itself: the name, the place, and the function, which must be pure.
const LAWS: [(&str, usize, &str); 4] = [("Combine", COMBINE, "combine"), ("Add", ADD, "add"), ("Subtract", SUBTRACT, "subtract"), ("Multiply", MULTIPLY, "multiply")];

/// The trait and function behind an operator, for the program's own types.
pub(crate) fn operator_law(op: BinaryOp) -> Option<(&'static str, usize, &'static str)> {
    let wanted = match op {
        BinaryOp::Add => ADD,
        BinaryOp::Sub => SUBTRACT,
        BinaryOp::Mul => MULTIPLY,
        _ => return None,
    };
    LAWS.iter().find(|(_, id, _)| *id == wanted).copied()
}

/// The name of a collection, its place, and its type parameters.
type CollectionInfo = (&'static str, usize, &'static [(&'static str, Bound)]);

/// The library's collections, in the order of their places.
pub(crate) const COLLECTIONS: [CollectionInfo; 11] = [
    ("HashMap", HASH_MAP, &[("K", Bound::Hash), ("V", Bound::Any)]),
    ("HashSet", HASH_SET, &[("T", Bound::Hash)]),
    ("SortedMap", SORTED_MAP, &[("K", Bound::Ord), ("V", Bound::Any)]),
    ("SortedSet", SORTED_SET, &[("T", Bound::Ord)]),
    ("Deque", DEQUE, &[("T", Bound::Any)]),
    ("PriorityQueue", PRIORITY_QUEUE, &[("T", Bound::Ord)]),
    ("MultiMap", MULTI_MAP, &[("K", Bound::Hash), ("V", Bound::Any)]),
    ("Bag", BAG, &[("T", Bound::Hash)]),
    ("BiMap", BI_MAP, &[("K", Bound::Hash), ("V", Bound::Hash)]),
    ("BitSet", BIT_SET, &[]),
    ("Grid", GRID, &[("T", Bound::Any)]),
];

/// The name of a collection, which is also its group in the library.
pub(crate) fn collection_name(id: usize) -> Option<&'static str> {
    COLLECTIONS.iter().find(|(_, at, _)| *at == id).map(|(name, ..)| *name)
}

/// The types of the keys and values of something that maps one to the other.
fn map_parts(ty: &Ty) -> Option<(Ty, Ty)> {
    match ty {
        Ty::Map(key, value) => Some(((**key).clone(), (**value).clone())),
        Ty::Generic(HASH_MAP | SORTED_MAP | BI_MAP, args) => Some((args[0].clone(), args[1].clone())),
        _ => None,
    }
}

/// As `map_parts`, for everything that a map literal can make.
fn literal_parts(ty: &Ty) -> Option<(Ty, Ty)> {
    if let Ty::Generic(MULTI_MAP, args) = ty { Some((args[0].clone(), args[1].clone())) } else { map_parts(ty) }
}

/// The type of the elements of a set, or of another collection that a list literal can make.
fn collected(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Set(element) => Some((**element).clone()),
        Ty::Generic(HASH_SET | SORTED_SET | DEQUE | PRIORITY_QUEUE | BAG, args) => Some(args[0].clone()),
        Ty::Named(BIT_SET) => Some(Ty::Int),
        _ => None,
    }
}

/// Built-in types whose names a program can use for its own.
fn common_names() -> Vec<(&'static str, usize)> {
    let mut out = vec![("Order", ORDER), ("Result", RESULT), ("Iterate", ITERATE)];
    out.extend(COLLECTIONS.iter().map(|(name, id, _)| (*name, *id)));
    out
}

const ONE_TYPE: &str = "several errors with `|` go in a `Result`, or where a type parameter follows `fails`";

/// How many types inside each other are looked at. A type such as `data Nest<T>(Nest<T[]>? inner)` has no end.
const MAX_INSIDE: usize = 64;

pub(crate) const MODULES: &[(&str, &str)] = &[("fs", "Fs"), ("hash", "Hash"), ("json", "Json"), ("env", "Env"), ("ui", "Ui")];

pub struct Report {
    pub errors: Vec<Diag>,
    /// What was not checked, in the order it was met, without repeats.
    pub skipped: Vec<String>,
}

/// What the code generator needs to know about a checked program.
pub(crate) struct Program<'a> {
    pub types: Vec<TypeInfo<'a>>,
    /// The built-in types, by name.
    pub type_names: HashMap<String, Option<usize>>,
    /// The value of each constant.
    pub constants: Vec<&'a Expr>,
    pub functions: Vec<FunctionInfo<'a>>,
    pub attached: Vec<Attached<'a>>,
    pub views: Vec<ViewInfo<'a>>,
    /// The type of each literal, shortened variant, written type and library call, by its place in the source.
    pub notes: HashMap<Span, Ty>,
    /// The type of each expression whose place in the source belongs to no expression of another type.
    pub statics: HashMap<Span, Ty>,
    /// The function of the library that each name on a value stands for, by the place of the name.
    pub library: HashMap<Span, &'static Function>,
    /// What each name found on a type's own list of functions, by the place of the name.
    pub targets: HashMap<Span, Target<'a>>,
    /// What each name declared outside types stands for, by its place. The same name can mean something else in another
    /// file, or in an upgrade step.
    pub globals: HashMap<Span, Global>,
    /// The versions of each store that can be saved.
    pub upgrades: HashMap<usize, Upgrades<'a>>,
    /// What the closure of each `spawn` uses from around it, by the closure's place.
    pub captures: HashMap<Span, Captures>,
    /// The functions that traits write for types without their own, by the place of their name.
    pub defaults: HashMap<Span, usize>,
    /// What number types the type parameters of a called function stand for, by the place of the call.
    pub kinds: HashMap<Span, Vec<(String, Ty)>>,
    /// Where entities are made that belong in a table.
    pub for_tables: HashSet<Span>,
    /// The rules of each `data` that has any: what they say, and their conditions.
    pub data_rules: HashMap<usize, Vec<(&'a str, &'a Expr)>>,
    /// Creations of such values from constants, which are checked before the program runs.
    pub certain: Vec<Expr>,
    /// Where `map` or `filter` is called on an optional, by the place of its name.
    pub optionals: HashSet<Span>,
    /// For each constant, its name and whether the compiler computes it. Others hold something that can change.
    pub constant_names: Vec<(String, bool)>,
    /// The `assert`s outside functions that use only constants.
    pub asserts: Vec<&'a Stmt>,
    /// Each `embed(...)` and `embed_text(...)`.
    pub embeds: HashSet<Span>,
    /// Whether it calls `ui.run`.
    pub has_window: bool,
    /// The calls with which a function ends by calling itself.
    pub tails: HashSet<Span>,
}

#[derive(Default)]
pub(crate) struct Captures {
    pub names: Vec<String>,
    /// Whether it uses `self`.
    pub this: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Global {
    Type(usize),
    Function(usize),
    Constant(usize),
    View(usize),
    /// Something the library gives the value whose member this is, such as `length` in `extend String`.
    Own,
}

/// The names that a file can use.
#[derive(Clone, Default)]
struct Names {
    /// `None` marks a declared type that cannot be checked yet.
    types: HashMap<String, Option<usize>>,
    /// Each one's type, and its place in the list.
    constants: HashMap<String, (Ty, usize)>,
    functions: HashMap<String, usize>,
    views: HashMap<String, usize>,
    /// The ones that come from imports without the module's name in front.
    imported: HashSet<String>,
    /// Names that exist but cannot be used, with the message and help that explain it.
    hidden: HashMap<String, (String, String)>,
}

impl Names {
    fn has(&self, name: &str) -> bool {
        self.types.contains_key(name) || self.constants.contains_key(name) || self.functions.contains_key(name) || self.views.contains_key(name)
    }
}

/// Something that a file declares outside types.
struct Export {
    name: String,
    visibility: Visibility,
    global: Global,
}

pub(crate) enum Target<'a> {
    /// A function or computed property attached to this type.
    Attached(Ty),
    /// A trait's function, so the value decides which one runs.
    Trait(&'a Function),
    /// `add` or `remove` on a table.
    Table,
}

pub(crate) fn check(sources: &Sources) -> (Report, Program<'_>) {
    let mut checker = Checker::new();
    checker.program(sources);
    let tails = tails::find(&checker);
    let mut errors = checker.errors;
    // A type may be looked up more than once, so drop repeats.
    let mut seen = HashSet::new();
    errors.retain(|d| seen.insert((d.span.start, d.message.clone())));
    errors.sort_by_key(|d| d.span.start);
    let Checker { types, names, constants, functions, attached, views, notes, statics, library, targets, globals, upgrades, captures, for_tables, data_rules, certain, optionals, constant_names, asserts, embeds, defaults, kinds, has_window, skipped, .. } = checker;
    (Report { errors, skipped }, Program { types, type_names: names.types, constants, functions, attached, views, notes, statics, library, targets, globals, upgrades, captures, for_tables, data_rules, certain, optionals, constant_names, asserts: asserts.into_iter().map(|(_, stmt)| stmt).collect(), embeds, defaults, kinds, has_window, tails })
}

fn prelude() -> &'static File {
    static PRELUDE: OnceLock<File> = OnceLock::new();
    PRELUDE.get_or_init(|| {
        let (file, errors) = crate::parse(include_str!("prelude.sor"));
        assert!(errors.is_empty(), "the prelude is broken: {errors:?}");
        file
    })
}

pub(crate) fn library(group: &str, name: &str) -> Option<&'static Function> {
    prelude().items.iter().find_map(|item| match &item.kind {
        ItemKind::Trait { name: n, functions, .. } if n.text == group => functions.iter().find(|f| f.name.text == name),
        _ => None,
    })
}

/// The group in which a function of the library is declared.
pub(crate) fn group_of_function(function: &'static Function) -> &'static str {
    let group = prelude().items.iter().find_map(|item| match &item.kind {
        ItemKind::Trait { name, functions, .. } if functions.iter().any(|f| std::ptr::eq(f, function)) => Some(name.text.as_str()),
        _ => None,
    });
    group.expect("the function is in the library")
}

pub(crate) fn has_attribute(function: &Function, name: &str) -> bool {
    function.attributes.iter().any(|a| a.text == name)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Bound {
    Eq,
    Hash,
    Ord,
    /// Any of the built-in number types.
    Number,
    /// Can go to a parallel task.
    Sendable,
    /// Follows `fails`, so it stands for errors. Nobody writes this one.
    Error,
    /// Everything. It only fills a place.
    Any,
    /// A trait, and what its type parameters stand for.
    Trait(usize, Vec<Ty>),
}

pub(crate) type Generics = Vec<(String, Vec<Bound>)>;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub has_default: bool,
}

/// What a caller needs to know about a function.
#[derive(Clone, Debug)]
pub(crate) struct Signature {
    pub name: String,
    pub generics: Generics,
    pub params: Vec<ParamInfo>,
    pub result: Ty,
    pub fails: Vec<Ty>,
    /// Library functions pass on the errors of closures given to them.
    pub passes_errors: bool,
}

pub(crate) struct FunctionInfo<'a> {
    pub decl: &'a Function,
    /// The file that declares it.
    module: usize,
    pub visibility: Visibility,
    pub owner: Option<Ty>,
    /// The type parameters of the type it belongs to.
    outer: Generics,
    pub foreign: Option<Foreign<'a>>,
    /// Implements a trait, so its parameters are fixed and may go unused.
    pub in_trait: bool,
    /// For an action: its `when`, and the place of that condition in the list of effects.
    pub action: Option<(Option<&'a Expr>, usize)>,
    pub signature: Option<Signature>,
    /// Known before the body is checked, unlike the rest of an inferred signature.
    pub params: Vec<ParamInfo>,
    pub state: State,
    /// Its place in the list of effects.
    pub node: usize,
}

impl FunctionInfo<'_> {
    pub fn is_in_first_file(&self) -> bool {
        self.module == 0
    }
}

/// Where a C function comes from.
#[derive(Clone, Copy)]
pub(crate) struct Foreign<'a> {
    pub library: Option<&'a str>,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum State {
    Waiting,
    Checking,
    Done,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum TypeKindInfo<'a> {
    Data(Vec<ParamInfo>),
    Enum(Vec<(String, Vec<ParamInfo>)>),
    Distinct(Ty),
    Trait(#[serde(skip)] &'a [Function]),
    /// A collection of the library, which has no fields of its own.
    Collection,
    Entity(EntityInfo),
}

/// An entity, or a store, which is an entity that holds tables.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct EntityInfo {
    pub is_store: bool,
    pub has_rules: bool,
    /// The types that have a table: this one, or some of it if it has type parameters.
    pub in_tables: Vec<Ty>,
    /// From the header; needed to create one.
    pub header: Vec<ParamInfo>,
    pub fields: Vec<Field>,
    /// Tables, `many ... by` and exposed parts. Each can only be read.
    pub views: Vec<(String, Ty)>,
    /// The entity type each table holds.
    pub tables: Vec<(String, Ty)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Field {
    pub name: String,
    pub ty: Ty,
    pub constant: bool,
}

impl EntityInfo {
    /// Whether its fields change only in actions.
    fn needs_action(&self, ty: &Ty) -> bool {
        self.is_store || self.has_rules || self.has_table(ty)
    }
    /// Whether a type of this kind has a table. If it has open type parameters, whether it might.
    fn has_table(&self, ty: &Ty) -> bool {
        self.in_tables.iter().any(|t| overlap(t, ty))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TypeInfo<'a> {
    pub name: String,
    /// For a type of an older version of a store. It exists only in upgrade steps.
    pub version: Option<u32>,
    /// Its type parameters.
    pub generics: Generics,
    module: usize,
    visibility: Visibility,
    pub kind: TypeKindInfo<'a>,
    /// For `data` with the layout of C.
    pub foreign: Option<Arc<TypeDecl>>,
}

impl TypeInfo<'_> {
    /// The same without anything that refers to the source, for the running program.
    pub fn detached(&self) -> TypeInfo<'static> {
        let kind = match &self.kind {
            TypeKindInfo::Data(fields) => TypeKindInfo::Data(fields.clone()),
            TypeKindInfo::Enum(variants) => TypeKindInfo::Enum(variants.clone()),
            TypeKindInfo::Distinct(base) => TypeKindInfo::Distinct(base.clone()),
            TypeKindInfo::Trait(_) => TypeKindInfo::Trait(&[]),
            TypeKindInfo::Collection => TypeKindInfo::Collection,
            TypeKindInfo::Entity(info) => TypeKindInfo::Entity(info.clone()),
        };
        TypeInfo { name: self.name.clone(), version: self.version, generics: self.generics.clone(), module: self.module, visibility: self.visibility, kind, foreign: self.foreign.clone() }
    }
    /// What the type parameters stand for in the type with these arguments.
    fn known(&self, args: &[Ty]) -> Known {
        self.generics.iter().map(|(name, _)| name.clone()).zip(args.iter().cloned()).collect()
    }
    /// The fields of an entity, with these arguments.
    pub fn entity_fields(&self, args: &[Ty]) -> Vec<Field> {
        let TypeKindInfo::Entity(entity) = &self.kind else { return Vec::new() };
        let known = self.known(args);
        entity.fields.iter().map(|f| Field { ty: f.ty.fill(&known), ..f.clone() }).collect()
    }
    /// Fields of this type, for the type with these arguments.
    pub fn filled<'f>(&self, fields: &'f [ParamInfo], args: &[Ty]) -> Cow<'f, [ParamInfo]> {
        if args.is_empty() {
            return Cow::Borrowed(fields);
        }
        let known = self.known(args);
        fields.iter().map(|f| ParamInfo { ty: f.ty.fill(&known), ..f.clone() }).collect()
    }
}

/// A written type whose type parameters may not be allowed. That is known once all types are.
struct Written {
    ty: Ty,
    span: Span,
    /// The type parameters that it could mention.
    around: Generics,
}

pub(crate) struct Computed<'a> {
    pub name: &'a Name,
    pub ty: Ty,
    pub value: &'a Expr,
    pub node: usize,
}

/// Functions, computed properties and traits that belong to a type.
pub(crate) struct Attached<'a> {
    module: usize,
    /// The type parameters that `ty` mentions.
    generics: Generics,
    pub ty: Ty,
    pub traits: Vec<(Ty, Span)>,
    /// Where it says `: Ord`.
    pub ord: Option<Span>,
    pub computed: Vec<Computed<'a>>,
    pub functions: Vec<usize>,
}

/// What a function changes or calls, for working out purity at the end.
#[derive(Default)]
struct Effects {
    /// Input, output or anything else that cannot be undone.
    outside: Option<(Span, String)>,
    /// Changes to entities.
    changes: Option<(Span, String)>,
    calls: Vec<(usize, Span, String)>,
    /// Reading a field of an entity.
    reads: Option<(Span, String)>,
    /// Where it must know what number type a type parameter stands for, and that type parameter.
    asks: Option<(Span, String)>,
    /// Calls that pass on what a type parameter stands for.
    open_calls: Vec<(usize, Span, String)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Variable,
    Constant,
    Parameter,
    LoopName,
    /// From `for var` in a view. Only a `bind:` can change it.
    Bound,
}

struct Local {
    name: String,
    ty: Ty,
    kind: Kind,
    span: Span,
    used: bool,
    /// Where a parallel task uses it.
    sent: Option<Span>,
    /// Whether it changes after its declaration.
    assigned: bool,
    /// If it starts as a function that the checker knows: whether that can go to a parallel task.
    carried: Option<parallel::Carried>,
    /// If it starts with a new buffer.
    buffer: Option<buffers::Private>,
}

/// Collects what `return` and `try` do in the function or closure being checked.
#[derive(Default)]
struct Exits {
    expected: Option<Ty>,
    seen: Option<Ty>,
    /// Errors that may leave, when they are inferred.
    fails: Vec<Ty>,
    /// Errors that may leave, when they are stated.
    allowed: Option<Vec<Ty>>,
}

/// The errors met inside a `try` or `catch`.
#[derive(Default)]
struct Sink {
    fails: Vec<Ty>,
    /// Something unknown was called, so it is unclear whether it can fail.
    unknown: bool,
}

#[derive(Default)]
struct Body {
    locals: Vec<Local>,
    /// Optional names known to hold a value here.
    present: HashSet<String>,
    /// Variables assigned inside a closure. They may change at any time, so they are never `present`.
    unstable: HashSet<String>,
    exits: Exits,
    sink: Option<Sink>,
    /// One entry per loop: whether it has a `break`.
    loops: Vec<bool>,
    /// The scopes around this code, and the errors of the tasks they start.
    scopes: Vec<(String, Vec<Ty>)>,
    /// The closures around this code that run as parallel tasks.
    borders: Vec<parallel::Border>,
    /// True after code that always leaves, such as `return`.
    left: bool,
    this: Option<Ty>,
    generics: Generics,
    in_unsafe: bool,
    /// Directly inside an action, not in a closure that could run later.
    in_action: bool,
    /// The last call that was an action. Its result may go unused.
    last_action: Option<Span>,
    /// These are the entry file's statements.
    is_entry: bool,
    /// Directly inside a view, where widgets can be.
    in_view: bool,
    /// The view being checked. It may read `ui.today`, because it runs again when the date changes.
    view_node: Option<usize>,
    /// Checking what a widget is bound to.
    binding: bool,
    /// Directly in the body of a `parallel for`, not in a closure inside it.
    in_parallel_for: bool,
    node: usize,
    /// In a closure that must be pure: how many names there are around it.
    pure_border: Option<usize>,
}

struct Checker<'a> {
    errors: Vec<Diag>,
    skipped: Vec<String>,
    types: Vec<TypeInfo<'a>>,
    /// What the names in the file being checked stand for. The other files' names wait in `scopes`.
    names: Names,
    module: usize,
    scopes: Vec<Names>,
    module_names: Vec<String>,
    /// What each file declares.
    exports: Vec<Vec<Export>>,
    constants: Vec<&'a Expr>,
    constant_types: Vec<Ty>,
    functions: Vec<FunctionInfo<'a>>,
    attached: Vec<Attached<'a>>,
    written: Vec<Written>,
    views: Vec<ViewInfo<'a>>,
    effects: Vec<Effects>,
    must_be_pure: Vec<(usize, Span, String)>,
    /// Where a function is used as a value, and which one. `None` is a pure one of a trait.
    named: HashMap<Span, Option<usize>>,
    /// Functions used as values, which then do not know what number type their type parameters stand for.
    must_not_ask: Vec<(usize, Span, String)>,
    /// The functions and computed properties whose callers say what number types their type parameters stand for.
    told: HashSet<usize>,
    /// What they say, by the place of the call.
    kinds: HashMap<Span, Vec<(String, Ty)>>,
    /// Checking a number that is calculated or compared with another value, which then says what type it has.
    beside: bool,
    /// The place in `effects` of the function that is about to be called.
    called: Option<usize>,
    /// Actions, which may change entities but do nothing outside the program.
    must_be_undoable: Vec<(usize, Span, String)>,
    /// Names declared by the entry file's statements, to explain why functions cannot see them.
    top_names: HashSet<String>,
    notes: HashMap<Span, Ty>,
    statics: HashMap<Span, Ty>,
    library: HashMap<Span, &'static Function>,
    targets: HashMap<Span, Target<'a>>,
    globals: HashMap<Span, Global>,
    upgrades: HashMap<usize, Upgrades<'a>>,
    /// Stores that the program opens from a file.
    opened: HashSet<usize>,
    captures: HashMap<Span, Captures>,
    /// What is known about each closure that has been checked.
    carried: HashMap<Span, parallel::Carried>,
    /// Why a function that should be `sendable` is not.
    stuck: HashMap<Span, String>,
    /// Reading a signature of the library, which can name types that programs cannot.
    in_library: bool,
    /// The next `try` is what a `for` goes over, so it also covers the errors of a pipeline.
    in_loop_head: bool,
    /// The next closure is the body of a `parallel for`.
    opens_parallel_for: bool,
    has_window: bool,
    for_tables: HashSet<Span>,
    data_rules: HashMap<usize, Vec<(&'a str, &'a Expr)>>,
    /// The headers of `data` with rules, for the default values.
    ruled_headers: HashMap<usize, &'a [Param]>,
    certain: Vec<Expr>,
    optionals: HashSet<Span>,
    constant_names: Vec<(String, bool)>,
    asserts: Vec<(usize, &'a Stmt)>,
    embeds: HashSet<Span>,
    files: Option<&'a Sources>,
    /// Checking the value of a module constant.
    in_const: bool,
    /// Code that the compiler runs, which may use a `pub` function only if that is marked `pure`.
    runs_early: Vec<usize>,
    /// Checking an `assert` of the entry file: how many names there are around it, and whether it uses one.
    uses_outer: Option<(usize, bool)>,
    /// Rules of `data`, which may not read entities.
    must_read_own: Vec<(usize, Span)>,
    defaults: HashMap<Span, usize>,
    /// The types of the store whose upgrade steps are being checked, by name.
    saved_names: HashMap<String, Ty>,
    body: Body,
}

enum Found<'a> {
    Value { ty: Ty, computed: bool },
    Function(usize, Known),
    /// With what the trait's type parameters stand for.
    TraitFunction(&'a Function, Known),
    Library(&'static Function, Known),
    Nothing,
}

impl<'a> Checker<'a> {
    fn new() -> Self {
        let mut checker = Checker {
            errors: Vec::new(),
            skipped: Vec::new(),
            types: Vec::new(),
            names: Names::default(),
            module: 0,
            scopes: Vec::new(),
            module_names: Vec::new(),
            exports: Vec::new(),
            constants: Vec::new(),
            constant_types: Vec::new(),
            functions: Vec::new(),
            attached: Vec::new(),
            written: Vec::new(),
            views: Vec::new(),
            effects: Vec::new(),
            must_be_pure: Vec::new(),
            named: HashMap::new(),
            must_not_ask: Vec::new(),
            told: HashSet::new(),
            kinds: HashMap::new(),
            beside: false,
            called: None,
            must_be_undoable: Vec::new(),
            top_names: HashSet::new(),
            notes: HashMap::new(),
            statics: HashMap::new(),
            library: HashMap::new(),
            targets: HashMap::new(),
            globals: HashMap::new(),
            upgrades: HashMap::new(),
            opened: HashSet::new(),
            captures: HashMap::new(),
            carried: HashMap::new(),
            stuck: HashMap::new(),
            has_window: false,
            in_library: false,
            in_loop_head: false,
            opens_parallel_for: false,
            for_tables: HashSet::new(),
            data_rules: HashMap::new(),
            ruled_headers: HashMap::new(),
            certain: Vec::new(),
            optionals: HashSet::new(),
            constant_names: Vec::new(),
            asserts: Vec::new(),
            embeds: HashSet::new(),
            files: None,
            in_const: false,
            runs_early: Vec::new(),
            uses_outer: None,
            must_read_own: Vec::new(),
            defaults: HashMap::new(),
            saved_names: HashMap::new(),
            body: Body::default(),
        };
        for name in ERRORS {
            let message = ParamInfo { name: "message".into(), ty: Ty::Str, has_default: false };
            checker.types.push(TypeInfo { name: (*name).into(), version: None, generics: Vec::new(), module: 0, visibility: Visibility::External, kind: TypeKindInfo::Data(vec![message]), foreign: None });
            checker.names.types.insert((*name).into(), Some(checker.types.len() - 1));
        }
        let variants = ["Less", "Equal", "Greater"].map(|n| (n.to_string(), Vec::new())).to_vec();
        let functions = |wanted: &str| prelude().items.iter().find_map(|item| match &item.kind {
            ItemKind::Trait { name, functions, .. } if name.text == wanted => Some(&functions[..]),
            _ => None,
        });
        let (combine, next) = (functions("Combine"), functions("Next"));
        let field = |name: &str, ty: &str| vec![ParamInfo { name: name.into(), ty: Ty::Param(ty.into()), has_default: false }];
        let results = vec![("Ok".to_string(), field("value", "T")), ("Failed".to_string(), field("error", "E"))];
        for (name, generics, kind) in [
            ("Order", Vec::new(), TypeKindInfo::Enum(variants)),
            ("Combine", vec![("T".to_string(), Vec::new())], TypeKindInfo::Trait(combine.expect("in the prelude"))),
            ("Result", ["T", "E"].map(|n| (n.to_string(), Vec::new())).to_vec(), TypeKindInfo::Enum(results)),
            ("Iterate", vec![("T".to_string(), Vec::new())], TypeKindInfo::Trait(next.expect("in the prelude"))),
        ] {
            checker.types.push(TypeInfo { name: name.into(), version: None, generics, module: 0, visibility: Visibility::External, kind, foreign: None });
        }
        for (name, _, params) in &COLLECTIONS {
            let generics = params.iter().map(|(n, bound)| (n.to_string(), if *bound == Bound::Any { Vec::new() } else { vec![bound.clone()] })).collect();
            checker.types.push(TypeInfo { name: (*name).into(), version: None, generics, module: 0, visibility: Visibility::External, kind: TypeKindInfo::Collection, foreign: None });
        }
        for (name, _, _) in &LAWS[1..] {
            let generics = ["T", "B"][..if *name == "Multiply" { 2 } else { 1 }].iter().map(|n| (n.to_string(), Vec::new())).collect();
            let kind = TypeKindInfo::Trait(functions(name).expect("in the prelude"));
            checker.types.push(TypeInfo { name: (*name).into(), version: None, generics, module: 0, visibility: Visibility::External, kind, foreign: None });
        }
        checker.names.types.extend(common_names().into_iter().map(|(name, id)| (name.to_string(), Some(id))));
        checker
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(Diag::new(span, message));
    }
    fn error_help(&mut self, span: Span, message: impl Into<String>, help: impl Into<String>) {
        self.errors.push(Diag::new(span, message).help(help));
    }
    fn skip(&mut self, what: &str) -> Ty {
        if !self.skipped.iter().any(|s| s == what) {
            self.skipped.push(what.into());
        }
        Ty::Unknown
    }
    fn node(&mut self) -> usize {
        self.effects.push(Effects::default());
        self.effects.len() - 1
    }

    // ------------------------------------------------------------ Writing types

    fn show(&self, ty: &Ty) -> String {
        write_type(ty, &|id| {
            let info = &self.types[id];
            // Two files can have a type with the same name.
            let is_twin = |t: &TypeInfo| t.version.is_none() && t.name == info.name && t.module != info.module;
            match info.version {
                Some(version) => format!("{} (version {version})", info.name),
                None if self.types.iter().any(is_twin) => format!("{}.{}", self.module_names[info.module], info.name),
                None => info.name.clone(),
            }
        })
    }
    fn show_all(&self, types: &[Ty]) -> String {
        types.iter().map(|t| self.show(t)).collect::<Vec<_>>().join(" | ")
    }

    // ------------------------------------------------------------ Declarations

    fn program(&mut self, sources: &'a Sources) {
        self.files = Some(sources);
        let files: Vec<&'a File> = sources.modules.iter().map(|m| &m.file).collect();
        self.module_names = sources.modules.iter().map(|m| m.name.clone()).collect();
        self.scopes = vec![self.names.clone(); files.len()];
        self.exports.resize_with(files.len(), Vec::new);
        self.each(&files, Self::declare_type_name);
        self.share(sources, true);
        self.each(&files, Self::declare_type);
        self.relate(&files);
        self.each(&files, Self::declare_values);
        self.share(sources, false);
        for item in &files[0].items {
            if let ItemKind::Stmt(Stmt { kind: StmtKind::Declare { names, .. }, .. }) = &item.kind {
                self.top_names.extend(names.iter().map(|n| n.text.clone()));
            }
        }
        for file in &files[1..] {
            if let Some(item) = file.items.iter().find(|i| matches!(&i.kind, ItemKind::Stmt(s) if !matches!(s.kind, StmtKind::Assert { .. }))) {
                let help = "an imported file only declares things; put this in a function";
                self.error_help(item.span, "only the program's first file has statements", help);
            }
        }
        for id in 0..self.functions.len() {
            self.complete(id);
        }
        self.check_traits();
        self.check_computed();
        self.check_views();
        self.each(&files, Self::check_item);
        self.each(&files, Self::check_exposed);
        self.enter(0);
        self.check_entry(files[0]);
        self.check_upgrades(sources);
        self.enter(0);
        self.check_written();
        self.check_purity();
    }

    /// Switches to the names of another file. Returns the one before.
    fn enter(&mut self, module: usize) -> usize {
        let before = std::mem::replace(&mut self.module, module);
        if before != module {
            self.scopes[before] = std::mem::take(&mut self.names);
            self.names = std::mem::take(&mut self.scopes[module]);
        }
        before
    }

    fn each(&mut self, files: &[&'a File], mut work: impl FnMut(&mut Self, &'a Item)) {
        for (module, file) in files.iter().enumerate() {
            self.enter(module);
            for item in &file.items {
                work(self, item);
            }
        }
    }

    /// Notes something that this file declares.
    fn export(&mut self, name: &Name, visibility: Visibility, global: Global) {
        self.globals.insert(name.span, global);
        self.exports[self.module].push(Export { name: name.text.clone(), visibility, global });
    }

    /// Gives each file the names from the modules it imports: either its types, or everything else.
    fn share(&mut self, sources: &Sources, types: bool) {
        for (module, source) in sources.modules.iter().enumerate() {
            self.enter(module);
            for (alias, from) in &source.imports {
                let explain = (format!("`{alias}` is a module, not a value"), format!("use something from it, as in `{alias}.name`"));
                self.names.hidden.insert(alias.clone(), explain);
                for Export { name, visibility, global } in &self.exports[*from] {
                    if matches!(global, Global::Type(_)) != types {
                        continue;
                    }
                    let full = format!("{alias}.{name}");
                    if *visibility == Visibility::Private {
                        let explain = (format!("`{name}` is private to `{}`", source_name(sources, *from)), "write `pub` before its declaration to use it here".to_string());
                        self.names.hidden.entry(name.clone()).or_insert_with(|| explain.clone());
                        self.names.hidden.insert(full, explain);
                        continue;
                    }
                    let is_twin = self.names.imported.contains(name);
                    // The built-in `Order` gives way, as for one that is declared here.
                    let is_own = self.names.has(name) && !is_twin && !self.names.types.get(name).is_some_and(|id| is_common(*id));
                    let mut spellings = vec![full.clone()];
                    if is_twin {
                        // Neither wins, and later ones do not either.
                        self.names.types.remove(name);
                        self.names.constants.remove(name);
                        self.names.functions.remove(name);
                        self.names.views.remove(name);
                        let explain = (format!("more than one imported module has `{name}`"), format!("say which one, as in `{full}`"));
                        self.names.hidden.insert(name.clone(), explain);
                    } else if !is_own {
                        self.names.imported.insert(name.clone());
                        spellings.push(name.clone());
                    }
                    for spelling in spellings {
                        match *global {
                            Global::Type(id) => drop(self.names.types.insert(spelling, Some(id))),
                            Global::Function(id) => drop(self.names.functions.insert(spelling, id)),
                            Global::Own => {}
                            Global::View(id) => drop(self.names.views.insert(spelling, id)),
                            Global::Constant(id) => {
                                let ty = self.constant_types[id].clone();
                                self.names.constants.insert(spelling, (ty, id));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Explains why an existing name cannot be used here. Returns whether that was the problem.
    fn explain_hidden(&mut self, name: &str, span: Span) -> bool {
        let Some((message, help)) = self.names.hidden.get(name).cloned() else { return false };
        self.error_help(span, message, help);
        true
    }

    /// An item can only mention types that can be used wherever it can.
    fn check_exposed(&mut self, item: &'a Item) {
        if item.visibility == Visibility::Private {
            return;
        }
        let mut found: Vec<&'a Type> = Vec::new();
        let function = |f: &'a Function, found: &mut Vec<&'a Type>| {
            found.extend(f.params.iter().map(|p| &p.ty).chain(&f.fails));
            if let ResultType::Type(ty) = &f.result {
                found.push(ty);
            }
        };
        let members = |members: &'a [Member], found: &mut Vec<&'a Type>| {
            for member in members {
                match &member.kind {
                    MemberKind::Field { ty, .. } | MemberKind::Computed { ty, .. } | MemberKind::Many { ty, .. } | MemberKind::Table { ty, .. } => found.push(ty),
                    MemberKind::Function(f) | MemberKind::Action { function: f, .. } => function(f, found),
                    MemberKind::View(view) => found.extend(view.params.iter().map(|p| &p.ty)),
                    _ => {}
                }
            }
        };
        let name = match &item.kind {
            ItemKind::Const { ty, name, .. } | ItemKind::Distinct { name, base: ty } => {
                found.push(ty);
                name
            }
            ItemKind::Data(decl) | ItemKind::Entity(decl) => {
                found.extend(decl.header.iter().map(|p| &p.ty).chain(&decl.traits));
                members(&decl.members, &mut found);
                &decl.name
            }
            ItemKind::Enum { name, traits, variants, members: all, .. } => {
                found.extend(variants.iter().flat_map(|v| &v.fields).map(|p| &p.ty).chain(traits));
                members(all, &mut found);
                name
            }
            ItemKind::Store { name, members: all, .. } => {
                members(all, &mut found);
                name
            }
            ItemKind::Trait { name, functions, .. } => {
                functions.iter().for_each(|f| function(f, &mut found));
                name
            }
            ItemKind::Function(f) => {
                function(f, &mut found);
                &f.name
            }
            ItemKind::View(View { name: Some(name), params, .. }) => {
                found.extend(params.iter().map(|p| &p.ty));
                name
            }
            _ => return,
        };
        for written in found {
            let mut hidden = None;
            if let Some(ty) = self.notes.get(&written.span) {
                ty.any(&mut |t| {
                    if let Ty::Named(id) | Ty::Generic(id, _) | Ty::Id(id, _) = t
                        && self.types[*id].visibility < item.visibility
                    {
                        hidden = Some(self.types[*id].name.clone());
                    }
                    hidden.is_some()
                });
            }
            if let Some(hidden) = hidden {
                let word = item.visibility.word();
                let message = format!("`{}` is `{word}`, but `{hidden}` in it is not", name.text);
                let help = format!("write `{word}` before the declaration of `{hidden}` too");
                self.error_help(written.span, message, help);
            }
        }
    }

    fn declare_type_name(&mut self, item: &'a Item) {
        let (name, kind) = match &item.kind {
            ItemKind::Data(d) => (&d.name, Some(TypeKindInfo::Data(Vec::new()))),
            ItemKind::Enum { name, .. } => (name, Some(TypeKindInfo::Enum(Vec::new()))),
            ItemKind::Distinct { name, .. } => (name, Some(TypeKindInfo::Distinct(Ty::Unknown))),
            ItemKind::Trait { name, functions, .. } => (name, Some(TypeKindInfo::Trait(functions))),
            ItemKind::Entity(d) => (&d.name, Some(TypeKindInfo::Entity(EntityInfo::default()))),
            ItemKind::Store { name, .. } => {
                (name, Some(TypeKindInfo::Entity(EntityInfo { is_store: true, ..EntityInfo::default() })))
            }
            _ => return,
        };
        if self.is_builtin_type(&name.text) {
            return self.error(name.span, format!("`{}` is already a built-in type", name.text));
        }
        let id = kind.map(|kind| {
            // Only its header matters to C.
            let foreign = if let ItemKind::Data(d) = &item.kind
                && d.foreign.is_some()
            {
                Some(Arc::new(TypeDecl { members: Vec::new(), header: d.header.iter().map(|p| Param { default: None, ..p.clone() }).collect(), ..d.clone() }))
            } else {
                None
            };
            let generics = match &item.kind {
                ItemKind::Data(TypeDecl { generics, .. }) | ItemKind::Entity(TypeDecl { generics, .. }) | ItemKind::Enum { generics, .. } | ItemKind::Trait { generics, .. } => generics.iter().map(|g| (g.name.text.clone(), Vec::new())).collect(),
                _ => Vec::new(),
            };
            self.types.push(TypeInfo { name: name.text.clone(), version: None, generics, module: self.module, visibility: item.visibility, kind, foreign });
            self.types.len() - 1
        });
        if let Some(id) = id {
            self.export(name, item.visibility, Global::Type(id));
        }
        // `Order` is a common name for other things, so a program can have its own.
        if self.names.types.insert(name.text.clone(), id).is_some_and(|old| !is_common(old)) {
            self.error(name.span, format!("there is already a type named `{}`", name.text));
        }
    }

    fn is_builtin_type(&self, name: &str) -> bool {
        ["Int", "Float", "Bool", "String", "Char", "Decimal", "Date", "Pointer", "Bytes", "Id", "Map", "Set", "Entry", "Task", "Sender", "Receiver", "Mutex", "Atomic", "Buffer", "File", "Scope", "Eq", "Hash", "Ord", "Sendable"].contains(&name)
            || SIZED.iter().any(|(n, ..)| *n == name)
    }

    /// The type that is declared with this name.
    fn type_id(&self, name: &Name) -> Option<usize> {
        if let Some(Global::Type(id)) = self.globals.get(&name.span) { Some(*id) } else { None }
    }

    fn declare_type(&mut self, item: &'a Item) {
        match &item.kind {
            ItemKind::Data(decl) => {
                let ty = self.declare_generics(&decl.name, &decl.generics, decl.header.iter());
                let fields = self.params(&decl.header, "field");
                if let Some(id) = self.type_id(&decl.name) {
                    self.types[id].kind = TypeKindInfo::Data(fields);
                    let rules: Vec<(&str, &Expr)> = decl.members.iter().filter_map(|m| if let MemberKind::Rule { text, condition } = &m.kind { Some((text.as_str(), condition)) } else { None }).collect();
                    if !rules.is_empty() {
                        self.data_rules.insert(id, rules);
                        self.ruled_headers.insert(id, &decl.header);
                    }
                    self.attach(ty, &decl.traits, &decl.members);
                }
                self.body.generics.clear();
            }
            ItemKind::Enum { name, generics, traits, variants, members } => {
                let ty = self.declare_generics(name, generics, variants.iter().flat_map(|v| &v.fields));
                let mut all: Vec<(String, Vec<ParamInfo>)> = Vec::new();
                for variant in variants {
                    if all.iter().any(|(n, _)| *n == variant.name.text) {
                        self.error(variant.name.span, format!("`{}` is listed twice", variant.name.text));
                    }
                    let fields = self.params(&variant.fields, "field");
                    all.push((variant.name.text.clone(), fields));
                }
                if all.is_empty() {
                    self.error(name.span, "an enum needs at least one variant");
                }
                if let Some(id) = self.type_id(name) {
                    self.types[id].kind = TypeKindInfo::Enum(all);
                    self.attach(ty, traits, members);
                }
                self.body.generics.clear();
            }
            ItemKind::Trait { name, generics, functions } => {
                let mut errors = HashSet::new();
                for function in functions {
                    function.fails.iter().for_each(|t| names_of_errors(t, true, &mut errors));
                    function.params.iter().for_each(|p| names_of_errors(&p.ty, false, &mut errors));
                }
                if let (Some(id), false) = (self.type_id(name), generics.is_empty()) {
                    self.types[id].generics = self.generics(generics, &errors);
                }
            }
            ItemKind::Entity(decl) => {
                let ty = self.declare_generics(&decl.name, &decl.generics, decl.header.iter());
                self.declare_entity(ty, &decl.name, &decl.header, &decl.traits, &decl.members);
                self.body.generics.clear();
            }
            ItemKind::Store { name, members, .. } => self.declare_entity(self.type_id(name).map_or(Ty::Unknown, Ty::Named), name, &[], &[], members),
            ItemKind::Distinct { name, base } => {
                let base = self.resolve(base);
                if let Some(id) = self.type_id(name) {
                    self.types[id].kind = TypeKindInfo::Distinct(base);
                }
            }
            ItemKind::Extend { generics, ty: written, traits, members } => {
                self.body.generics = self.generics(generics, &HashSet::new());
                let ty = self.resolve(written);
                let unused = generics.iter().find(|g| !ty.any(&mut |t| *t == Ty::Param(g.name.text.clone())));
                if matches!(ty, Ty::Param(_)) {
                    self.error_help(written.span, "a type parameter alone cannot be extended", "name a type, as in `extend<T> T[]`");
                } else if let (Some(unused), false) = (unused, ty.is_unknown()) {
                    self.error_help(unused.name.span, format!("`{}` is not part of `{}`", unused.name.text, self.show(&ty)), "remove it, or use it in the type");
                } else {
                    let fixed = |t: &Ty| matches!(t, Ty::Generic(_, args) if args.iter().any(|a| !matches!(a, Ty::Param(_))));
                    if let (Some(first), true) = (traits.first(), ty.any(&mut |t| fixed(t))) {
                        // A running program does not know what the type parameters of a value stand for.
                        self.error_help(first.span, format!("only some types of this kind would get a trait, and `{}` is one of them", self.show(&ty)), "give it to all of them, as in `extend<T> Page<T>: Describe`");
                    }
                    self.attach(ty, traits, members);
                }
                self.body.generics.clear();
            }
            _ => {}
        }
    }

    /// Works out the type parameters of a declared type. Gives the type as its own members see it, such as `Page<T>`.
    fn declare_generics<'f>(&mut self, name: &Name, generics: &[Generic], fields: impl Iterator<Item = &'f Param>) -> Ty {
        let Some(id) = self.type_id(name) else { return Ty::Unknown };
        if generics.is_empty() {
            return Ty::Named(id);
        }
        let mut errors = HashSet::new();
        fields.for_each(|f| names_of_errors(&f.ty, false, &mut errors));
        let generics = self.generics(generics, &errors);
        self.types[id].generics = generics.clone();
        self.body.generics = generics;
        self.whole_type(id)
    }

    /// `Page<T>` for a type with type parameters, and otherwise just the type.
    fn whole_type(&self, id: usize) -> Ty {
        let generics = &self.types[id].generics;
        if generics.is_empty() { Ty::Named(id) } else { Ty::Generic(id, generics.iter().map(|(n, _)| Ty::Param(n.clone())).collect()) }
    }

    fn data_fields(&self, ty: &Ty) -> Option<Vec<ParamInfo>> {
        let info = &self.types[ty.id()?];
        if let TypeKindInfo::Data(fields) = &info.kind { Some(info.filled(fields, ty.args()).into_owned()) } else { None }
    }

    /// The types inside a `data` value, enum or distinct type.
    fn held(&self, ty: &Ty) -> Vec<Ty> {
        let Some(id) = ty.id() else { return Vec::new() };
        let parts: Vec<&Ty> = match &self.types[id].kind {
            TypeKindInfo::Data(fields) => fields.iter().map(|f| &f.ty).collect(),
            TypeKindInfo::Enum(all) => all.iter().flat_map(|(_, fields)| fields.iter().map(|f| &f.ty)).collect(),
            TypeKindInfo::Distinct(base) => vec![base],
            TypeKindInfo::Collection => return ty.args().to_vec(),
            TypeKindInfo::Trait(_) | TypeKindInfo::Entity(_) => Vec::new(),
        };
        let known = self.types[id].known(ty.args());
        parts.into_iter().map(|t| t.fill(&known)).collect()
    }

    /// What the type parameters of these members stand for if they belong to `ty`.
    fn belongs(&self, attached: &Attached, ty: &Ty) -> Option<Known> {
        let known = self.matches(attached, ty)?;
        let allowed = attached.generics.iter().all(|(name, bounds)| bounds.iter().all(|b| self.satisfies(&known[name], &fill_bound(b, &known))));
        allowed.then_some(known)
    }

    /// As `belongs`, but whatever the type parameters are allowed to be.
    fn matches(&self, attached: &Attached, ty: &Ty) -> Option<Known> {
        let mut known = Known::new();
        for (name, _) in &attached.generics {
            unify(&attached.ty, ty, &mut known, name);
            known.get(name)?;
        }
        (attached.ty.fill(&known) == *ty).then_some(known)
    }

    fn entity(&self, id: usize) -> Option<&EntityInfo> {
        if let TypeKindInfo::Entity(info) = &self.types[id].kind { Some(info) } else { None }
    }
    fn entity_mut(&mut self, id: usize) -> Option<&mut EntityInfo> {
        if let TypeKindInfo::Entity(info) = &mut self.types[id].kind { Some(info) } else { None }
    }
    fn entity_of(&self, ty: &Ty) -> Option<&EntityInfo> {
        self.entity(ty.id()?)
    }

    fn declare_entity(&mut self, whole: Ty, name: &'a Name, header: &'a [Param], traits: &'a [Type], members: &'a [Member]) {
        let params = self.params(header, "field");
        let mut fields: Vec<Field> = header
            .iter()
            .zip(&params)
            .map(|(p, info)| Field { name: info.name.clone(), ty: info.ty.clone(), constant: p.constant })
            .collect();
        let mut taken: HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
        if let Some(param) = header.iter().find(|p| p.name.text == "id") {
            self.error_help(param.name.span, "every entity already has an `id`", "choose another name");
        }
        taken.insert("id".into());
        let is_store = self.type_id(name).and_then(|id| self.entity(id)).is_some_and(|e| e.is_store);
        if is_store {
            taken.insert("saved".into());
        }
        for member in members {
            let name = match &member.kind {
                MemberKind::Field { ty, constant, name, value } => {
                    let ty = self.resolve(ty);
                    if value.is_none() && !ty.has_default() {
                        let message = format!("`{}` has no default, so `{}` needs a value", self.show(&ty), name.text);
                        self.error_help(name.span, message, "add `= ...`, or put it in the header so that creating one requires it");
                    }
                    fields.push(Field { name: name.text.clone(), ty, constant: *constant });
                    name
                }
                MemberKind::Many { name, .. } | MemberKind::Table { name, .. } | MemberKind::Computed { name, .. } => name,
                MemberKind::Function(f) | MemberKind::Action { function: f, .. } => &f.name,
                MemberKind::Expose(paths) => {
                    for path in paths {
                        let name = &path[path.len() - 1];
                        if !taken.insert(name.text.clone()) {
                            self.error(name.span, format!("`{}` is declared twice", name.text));
                        }
                    }
                    continue;
                }
                MemberKind::View(view) => match &view.name {
                    Some(name) => name,
                    None => continue,
                },
                MemberKind::Rule { .. } => continue,
                MemberKind::Upgrade { version, .. } => {
                    if !is_store {
                        self.error_help(version.span, "only a store has upgrade steps", "move this to the store that saves it");
                    }
                    continue;
                }
            };
            if !taken.insert(name.text.clone()) {
                let message = if name.text == "id" { "every entity already has an `id`".into() } else if is_store && name.text == "saved" { "every store already has `saved`".into() } else { format!("`{}` is declared twice", name.text) };
                self.error(name.span, message);
            }
        }
        let Some(id) = self.type_id(name) else { return };
        let has_rules = members.iter().any(|m| matches!(m.kind, MemberKind::Rule { .. }));
        if let Some(info) = self.entity_mut(id) {
            info.has_rules = has_rules;
            info.header = params;
            info.fields = fields;
        }
        self.attach(whole, traits, members);
    }

    /// Connects entities to each other, once all of them are known.
    fn relate(&mut self, files: &[&'a File]) {
        let mut entities = Vec::new();
        for item in files.iter().flat_map(|f| &f.items) {
            let (name, members) = match &item.kind {
                ItemKind::Entity(decl) => (&decl.name, &decl.members),
                ItemKind::Store { name, members, .. } => (name, members),
                _ => continue,
            };
            if let Some(id) = self.type_id(name) {
                entities.push((id, members));
            }
        }
        for &(id, members) in &entities {
            for member in members {
                let MemberKind::Table { ty: written, name } = &member.kind else { continue };
                if !self.entity(id).is_some_and(|e| e.is_store) {
                    self.error_help(name.span, "only a store has tables", "use a list, or move the table to a store");
                    continue;
                }
                let module = self.types[id].module;
                self.enter(module);
                let ty = self.resolve(written);
                let held = match ty.id() {
                    Some(held) if self.entity(held).is_some_and(|e| !e.is_store) => held,
                    _ if ty.is_unknown() => continue,
                    _ => {
                        let message = format!("a table holds entities, and `{}` is not one", self.show(&ty));
                        self.error(written.span, message);
                        continue;
                    }
                };
                let entity = self.entity_mut(held).expect("checked above");
                let is_taken = entity.in_tables.contains(&ty);
                entity.in_tables.push(ty.clone());
                if is_taken {
                    let message = format!("`{}` already has a table", self.show(&ty));
                    self.error(name.span, message);
                }
                let store = self.entity_mut(id).expect("checked above");
                store.tables.push((name.text.clone(), ty.clone()));
                store.views.push((name.text.clone(), Ty::List(Box::new(ty))));
            }
        }
        for &(id, members) in &entities {
            for member in members {
                let MemberKind::Many { ty: written, name, by } = &member.kind else { continue };
                let module = self.types[id].module;
                self.enter(module);
                self.body.generics = self.types[id].generics.clone();
                let ty = self.resolve(written);
                self.body.generics.clear();
                self.entity_mut(id).expect("an entity").views.push((name.text.clone(), Ty::List(Box::new(ty.clone()))));
                if ty == Ty::Unknown {
                    continue;
                }
                let Some(target) = self.entity_of(&ty) else {
                    let message = format!("`many` needs an entity, and `{}` is not one", self.show(&ty));
                    self.error(written.span, message);
                    continue;
                };
                let known = self.types[ty.id().unwrap()].known(ty.args());
                let field = target.fields.iter().find(|f| f.name == by.text).map(|f| f.ty.fill(&known));
                let in_table = target.has_table(&ty);
                let whole = self.whole_type(id);
                let (this, other) = (self.show(&whole), self.show(&ty));
                match field {
                    Some(field) if *field.present() == whole => {}
                    Some(field) => {
                        let message = format!("`{other}.{}` is `{}`, so it does not link to `{this}`", by.text, self.show(&field));
                        self.error(by.span, message);
                    }
                    None => self.error_help(by.span, format!("`{other}` has no field `{}`", by.text), format!("`by` names the field of `{other}` that holds the `{this}`")),
                }
                if !in_table {
                    self.error_help(written.span, format!("`{other}` is in no table, so they cannot be found"), format!("add `table {other} ...` to a store"));
                }
            }
        }
        // An exposed part may itself be exposed, so repeat until nothing new is found.
        let mut waiting: Vec<(usize, &'a [Name])> = Vec::new();
        for &(id, members) in &entities {
            for member in members {
                if let MemberKind::Expose(paths) = &member.kind {
                    waiting.extend(paths.iter().map(|path| (id, path.as_slice())));
                }
            }
        }
        loop {
            let before = waiting.len();
            waiting.retain(|(id, path)| {
                self.body.generics = self.types[*id].generics.clone();
                match self.exposed(*id, path) {
                    Ok(ty) => {
                        let name = path[path.len() - 1].text.clone();
                        self.entity_mut(*id).expect("an entity").views.push((name, ty));
                        false
                    }
                    Err(_) => true,
                }
            });
            if waiting.len() == before {
                break;
            }
        }
        self.body.generics.clear();
        for (id, path) in waiting {
            if let Err(problem) = self.exposed(id, path) {
                self.errors.push(problem);
            }
            let name = path[path.len() - 1].text.clone();
            self.entity_mut(id).expect("an entity").views.push((name, Ty::Unknown));
        }
    }

    /// The type of `person.name` in an `expose`.
    fn exposed(&self, id: usize, path: &[Name]) -> Result<Ty, Diag> {
        let mut ty = self.whole_type(id);
        for (i, name) in path.iter().enumerate() {
            let span = name.span;
            let next = match self.member(&ty, &name.text) {
                Found::Value { ty, .. } => ty,
                Found::Nothing => return Err(Diag::new(span, format!("`{}` has no `{}`", self.show(&ty), name.text))),
                _ => return Err(Diag::new(span, format!("`{}` is a function, and only values can be exposed", name.text))),
            };
            if i + 1 < path.len() {
                if next.is_optional() {
                    let diag = Diag::new(span, format!("`{}` may be `none`, so its parts cannot be exposed", name.text));
                    return Err(diag.help("only a link that is always there can be exposed"));
                }
                if self.entity_of(&next).is_none() && next != Ty::Unknown {
                    return Err(Diag::new(span, format!("`{}` is not an entity", name.text)));
                }
            }
            ty = next;
        }
        Ok(ty)
    }

    fn attach(&mut self, ty: Ty, traits: &'a [Type], members: &'a [Member]) {
        let generics = self.body.generics.clone();
        let mut attached = Attached { module: self.module, generics: generics.clone(), ty: ty.clone(), traits: Vec::new(), ord: None, computed: Vec::new(), functions: Vec::new() };
        for written in traits {
            if matches!(&written.kind, TypeKind::Named { path, args } if path.len() == 1 && path[0].text == "Ord" && args.is_empty()) {
                attached.ord = Some(written.span);
                if !matches!(self.types.get(ty.id().unwrap_or(usize::MAX)).map(|t| &t.kind), Some(TypeKindInfo::Data(_) | TypeKindInfo::Enum(_) | TypeKindInfo::Distinct(_))) {
                    let message = format!("`{}` cannot be given an order", self.show(&ty));
                    self.error_help(written.span, message, "only `data`, enums and distinct types can have `: Ord`");
                    attached.ord = None;
                }
                continue;
            }
            if let Some(law) = self.law(written, &ty) {
                attached.traits.push((law, written.span));
                continue;
            }
            match self.resolve(written) {
                ty @ (Ty::Named(id) | Ty::Generic(id, _)) if matches!(self.types[id].kind, TypeKindInfo::Trait(_)) => {
                    attached.traits.push((ty, written.span));
                }
                Ty::Unknown => {}
                other => {
                    let message = format!("`{}` is not a trait", self.show(&other));
                    self.error(written.span, message);
                }
            }
        }
        if let (Some((_, span)), Some(HASH_MAP | HASH_SET)) = (attached.traits.first(), ty.id()) {
            let other = if ty.id() == Some(HASH_MAP) { "Map" } else { "Set" };
            self.errors.push(Diag::new(*span, format!("a running program does not tell `{}` from a `{other}`", self.show(&ty))).help(format!("give the trait to `{other}`")));
        }
        for (i, (added, span)) in attached.traits.iter().enumerate() {
            let same = |(t, _): &&(Ty, Span)| matches!(t, Ty::Generic(..)) && t.id() == added.id();
            let others = self.attached.iter().filter(|a| overlap(&a.ty, &ty)).flat_map(|a| &a.traits);
            if let Some((other, _)) = attached.traits[..i].iter().chain(others).find(same) {
                let message = format!("`{}` already has the trait as `{}`", self.show(&ty), self.show(other));
                self.errors.push(Diag::new(*span, message).help("a type has each trait once, with one choice of types"));
            }
        }
        let mut names: HashSet<&str> = HashSet::new();
        // For entities, `declare_entity` looks after the other members and repeated names.
        let is_entity = self.entity_of(&ty).is_some();
        if let Some(fields) = self.data_fields(&ty) {
            let taken: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
            for member in members {
                if let MemberKind::Computed { name, .. } | MemberKind::Function(Function { name, .. }) = &member.kind
                    && taken.contains(&name.text)
                {
                    self.error(name.span, format!("there is already a field named `{}`", name.text));
                }
            }
        }
        for member in members {
            let name = match &member.kind {
                MemberKind::Computed { ty, name, value } => {
                    let (ty, node) = (self.resolve(ty), self.node());
                    self.must_be_pure.push((node, name.span, format!("the computed property `{}`", name.text)));
                    attached.computed.push(Computed { name, ty, value, node });
                    if !is_entity {
                        self.told.insert(node);
                    }
                    name
                }
                MemberKind::Function(function) => {
                    let id = self.add_function(function, Visibility::Private, Some(attached.ty.clone()), None);
                    self.functions[id].in_trait = !traits.is_empty();
                    let is_law = (function.name.text == "compare" && attached.ord.is_some()) || LAWS.iter().any(|(_, id, name)| function.name.text == *name && attached.traits.iter().any(|(t, _)| t.id() == Some(*id)));
                    if is_law {
                        self.must_be_pure.push((self.functions[id].node, function.name.span, format!("`{}`", function.name.text)));
                    }
                    self.functions[id].outer = generics.clone();
                    if !is_entity {
                        self.told.insert(self.functions[id].node);
                    }
                    attached.functions.push(id);
                    &function.name
                }
                MemberKind::Action { function, when } if is_entity => {
                    let id = self.add_function(function, Visibility::Private, Some(attached.ty.clone()), None);
                    self.functions[id].outer = generics.clone();
                    let when_node = self.node();
                    self.functions[id].outer = generics.clone();
                    self.functions[id].action = Some((when.as_ref(), when_node));
                    let what = format!("the action `{}`", function.name.text);
                    self.must_be_undoable.push((self.functions[id].node, function.name.span, what));
                    self.must_be_pure.push((when_node, function.name.span, format!("the `when` of `{}`", function.name.text)));
                    attached.functions.push(id);
                    continue;
                }
                _ if is_entity => continue,
                MemberKind::Rule { condition, .. } => {
                    let is_own = ty.id().and_then(|id| self.data_rules.get(&id)).is_some_and(|all| all.iter().any(|(_, c)| c.span == condition.span));
                    if !is_own {
                        self.error_help(member.span, "a rule cannot be here", "rules are in the declaration of `data`, an entity or a store");
                    }
                    continue;
                }
                MemberKind::Field { name, .. } => {
                    self.error_help(name.span, "only entities have fields in their body", "put it in the header");
                    continue;
                }
                _ => {
                    self.error(member.span, "this belongs in an entity or a store");
                    continue;
                }
            };
            if !is_entity && !names.insert(&name.text) {
                self.error(name.span, format!("`{}` is declared twice", name.text));
            }
            // Another `extend`, maybe in another file, may have the same.
            let has = |a: &Attached| a.computed.iter().any(|c| c.name.text == name.text) || a.functions.iter().any(|f| self.functions[*f].decl.name.text == name.text);
            if self.attached.iter().any(|a| overlap(&a.ty, &attached.ty) && has(a)) {
                let message = format!("`{}` already has `{}`", self.show(&attached.ty), name.text);
                self.error_help(name.span, message, "choose another name");
            } else if has_library_member(&attached.ty, &name.text) {
                let message = format!("`{}` already has `{}` in the library", self.show(&attached.ty), name.text);
                self.error_help(name.span, message, "choose another name");
            }
        }
        self.attached.push(attached);
    }

    fn add_function(&mut self, decl: &'a Function, visibility: Visibility, owner: Option<Ty>, foreign: Option<Foreign<'a>>) -> usize {
        let node = self.node();
        if foreign.is_some() {
            self.effects[node].outside = Some((decl.name.span, "calls foreign code".into()));
        }
        if decl.pure {
            self.must_be_pure.push((node, decl.name.span, format!("`{}`", decl.name.text)));
        }
        if owner.is_none() {
            self.told.insert(node);
        }
        let state = State::Waiting;
        self.functions.push(FunctionInfo { decl, module: self.module, visibility, owner, outer: Vec::new(), foreign, in_trait: false, action: None, signature: None, params: Vec::new(), state, node });
        self.functions.len() - 1
    }

    fn declare_values(&mut self, item: &'a Item) {
        let taken = |this: &mut Self, name: &Name| {
            let known = this.names.constants.contains_key(&name.text) || this.names.functions.contains_key(&name.text)
                || this.names.views.contains_key(&name.text);
            if known {
                this.error(name.span, format!("`{}` is declared twice", name.text));
            }
        };
        match &item.kind {
            ItemKind::Const { ty, name, value } => {
                taken(self, name);
                let ty = self.resolve(ty);
                let id = self.constants.len();
                self.constants.push(value);
                self.constant_types.push(ty.clone());
                self.names.constants.insert(name.text.clone(), (ty, id));
                self.export(name, item.visibility, Global::Constant(id));
            }
            ItemKind::Trait { name, functions, .. } => {
                let Some(id) = self.type_id(name) else { return };
                // Each is checked once, for a value that is only known to have the trait.
                for function in functions.iter().filter(|f| f.body.is_some()) {
                    let added = self.add_function(function, item.visibility, Some(self.whole_type(id)), None);
                    self.functions[added].outer = self.types[id].generics.clone();
                    self.defaults.insert(function.name.span, added);
                }
            }
            ItemKind::Function(function) => {
                taken(self, &function.name);
                let id = self.add_function(function, item.visibility, None, None);
                self.names.functions.insert(function.name.text.clone(), id);
                self.export(&function.name, item.visibility, Global::Function(id));
            }
            ItemKind::Extern { abi, library, functions } => {
                if abi.text != "C" {
                    self.error_help(abi.span, format!("foreign code of the kind `{}` is not known", abi.text), "write `extern \"C\"`");
                }
                if let Some(library) = library
                    && (library.text.is_empty() || library.text.contains(['/', '\\', '\0']))
                {
                    let help = "write a name such as `sqlite3`, and put the library next to the program if the system does not have it";
                    self.error_help(library.span, "this is not the name of a library", help);
                }
                let foreign = Foreign { library: library.as_ref().map(|l| l.text.as_str()) };
                for function in functions {
                    taken(self, &function.name);
                    let id = self.add_function(function, item.visibility, None, Some(foreign));
                    self.names.functions.insert(function.name.text.clone(), id);
                    self.export(&function.name, item.visibility, Global::Function(id));
                }
            }
            ItemKind::View(view) => {
                if let Some(name) = &view.name {
                    taken(self, name);
                }
                self.declare_view(view, None, item.span);
                if let Some(name) = &view.name
                    && let Some(&id) = self.names.views.get(&name.text)
                {
                    self.export(name, item.visibility, Global::View(id));
                }
            }
            ItemKind::Entity(TypeDecl { name, members, .. }) | ItemKind::Store { name, members, .. } => {
                let owner = self.type_id(name);
                self.body.generics = owner.map_or(Vec::new(), |id| self.types[id].generics.clone());
                for member in members {
                    if let (MemberKind::View(view), Some(_)) = (&member.kind, owner) {
                        self.declare_view(view, owner, member.span);
                    }
                }
                self.body.generics.clear();
            }
            _ => {}
        }
    }

    fn params(&mut self, params: &'a [Param], what: &str) -> Vec<ParamInfo> {
        let mut out: Vec<ParamInfo> = Vec::new();
        for param in params {
            if out.iter().any(|p| p.name == param.name.text) {
                self.error(param.name.span, format!("there are two {what}s named `{}`", param.name.text));
            }
            let ty = if what == "parameter" { self.parameter_type(&param.ty) } else { self.resolve(&param.ty) };
            out.push(ParamInfo { name: param.name.text.clone(), ty, has_default: param.default.is_some() });
        }
        out
    }

    // ------------------------------------------------------------ Looking up types

    /// Only a parameter can be a scope, so that a scope cannot outlive its block unnoticed.
    fn parameter_type(&mut self, ty: &Type) -> Ty {
        match &ty.kind {
            TypeKind::Named { path, args } if args.is_empty() && matches!(&path[..], [name] if name.text == "Scope") => {
                self.notes.insert(ty.span, Ty::Scope);
                Ty::Scope
            }
            _ => self.resolve(ty),
        }
    }

    fn resolve(&mut self, ty: &Type) -> Ty {
        let found = self.resolve_inner(ty);
        self.notes.insert(ty.span, found.clone());
        found
    }

    fn resolve_inner(&mut self, ty: &Type) -> Ty {
        match &ty.kind {
            TypeKind::List(inner) => {
                let element = self.element(inner, "a list");
                Ty::List(Box::new(element))
            }
            TypeKind::Optional(inner) => self.resolve(inner).optional(),
            TypeKind::Tuple(parts) => Ty::Tuple(parts.iter().map(|t| self.resolve(t)).collect()),
            TypeKind::Function { pure, sendable, params, result, fails } => Ty::Func {
                pure: *pure,
                sendable: *sendable,
                params: params.iter().map(|t| self.resolve(t)).collect(),
                result: Box::new(match &**result {
                    ResultType::Type(t) => self.resolve(t),
                    _ => Ty::Void,
                }),
                fails: self.resolve_fails(fails),
            },
            TypeKind::AnyOf(all) => {
                let found = self.resolve_fails(all);
                errors_type(&found)
            }
            TypeKind::Named { path, args } => self.resolve_name(path, args, ty.span),
        }
    }

    /// Collections cannot hold optionals, so that "missing" always has one meaning.
    fn element(&mut self, ty: &Type, what: &str) -> Ty {
        let element = self.resolve(ty);
        if element.is_optional() {
            self.error_help(ty.span, format!("{what} cannot hold optional values"), "remove the `?`");
        }
        element.present().clone()
    }

    fn resolve_name(&mut self, path: &[Name], args: &[Type], span: Span) -> Ty {
        if path.len() > 1 && MODULES.iter().any(|(n, _)| *n == path[0].text) {
            return self.skip(&format!("types from `{}`", path[0].text));
        }
        let name = &path.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(".");
        let is_generic = self.names.types.get(name).copied().flatten().is_some_and(|id| !self.types[id].generics.is_empty());
        if let (Some(several), false) = (args.iter().find(|a| matches!(a.kind, TypeKind::AnyOf(_))), is_generic) {
            self.error_help(several.span, "only one type can be here", ONE_TYPE);
            return Ty::Unknown;
        }
        if name == "Map" || name == "Entry" {
            let [key, value] = args else {
                self.error_help(span, format!("`{name}` needs a key and a value type"), "write `Map<String, Int>`");
                return Ty::Unknown;
            };
            let key_type = self.element(key, "a map");
            if !self.satisfies(&key_type, &Bound::Hash) {
                let message = format!("`{}` cannot be the key of a map", self.show(&key_type));
                self.error(key.span, message);
            }
            let value = self.element(value, "a map");
            let (key, value) = (Box::new(key_type), Box::new(value));
            return if name == "Map" { Ty::Map(key, value) } else { Ty::Entry(key, value) };
        }
        if name == "Buffer" {
            let [element] = args else {
                self.error_help(span, "`Buffer` needs the type of its elements", "write something like `Buffer<Int>`");
                return Ty::Unknown;
            };
            return Ty::Buffer(Box::new(self.element(element, "a buffer")));
        }
        if name == "Set" {
            let [element] = args else {
                self.error_help(span, "`Set` needs the type of its elements", "write something like `Set<String>`");
                return Ty::Unknown;
            };
            let ty = self.element(element, "a set");
            if !self.satisfies(&ty, &Bound::Hash) {
                let message = format!("`{}` cannot be in a set", self.show(&ty));
                self.error(element.span, message);
            }
            return Ty::Set(Box::new(ty));
        }
        if name == "Scope" {
            self.error_help(span, "only a parameter of a function can be a `Scope`", "a scope ends with its block, so nothing can keep it");
            return Ty::Unknown;
        }
        if ["Bytes", "Task", "Sender", "Receiver", "Mutex", "Atomic"].contains(&name.as_str()) {
            return self.parallel_type(name, args, span);
        }
        if let Some(kind) = SharedKind::named(name)
            && (self.in_library || !self.names.types.contains_key(name))
        {
            return self.shared_type(kind, args, span);
        }
        // A program may have an `Actor` of its own, such as one in a film.
        if name == "Actor" && !self.names.types.contains_key(name) {
            return self.actor_type(args, span);
        }
        if name == "Pipeline" && self.in_library {
            let item = self.resolve(&args[0]);
            return Ty::Pipeline(Box::new(item), args[1..].iter().map(|a| self.resolve(a)).collect());
        }
        if name == "Id" {
            return match args.iter().map(|a| self.resolve(a)).collect::<Vec<_>>().as_slice() {
                [ty] if self.entity_of(ty).is_some() => Ty::Id(ty.id().unwrap(), ty.args().to_vec()),
                [Ty::Unknown] => Ty::Unknown,
                _ => {
                    self.error_help(span, "`Id` needs an entity", "write something like `Id<Invoice>`");
                    Ty::Unknown
                }
            };
        }
        // In an upgrade step, `Page<Int>` can be a type of an older version.
        if let (Some(Some(id)), false) = (self.names.types.get(&named_text(name, args)), args.is_empty()) {
            return Ty::Named(*id);
        }
        if let Some(Some(id)) = self.names.types.get(name).copied()
            && !self.types[id].generics.is_empty()
            && !self.body.generics.iter().any(|(n, _)| n == name)
        {
            let wanted = self.types[id].generics.len();
            if args.len() != wanted {
                args.iter().for_each(|a| drop(self.resolve(a)));
                let example = vec!["Int"; wanted].join(", ");
                let message = format!("`{name}` needs {}", count(wanted, "type"));
                self.error_help(span, message, format!("write something like `{name}<{example}>`"));
                return Ty::Unknown;
            }
            let ty = Ty::Generic(id, args.iter().map(|a| self.element(a, "a type parameter")).collect());
            self.written.push(Written { ty: ty.clone(), span, around: self.body.generics.clone() });
            return ty;
        }
        if !args.is_empty() {
            self.error(span, format!("`{name}` does not take types in `< >`"));
        }
        if self.body.generics.iter().any(|(n, _)| n == name) {
            return Ty::Param(name.clone());
        }
        match name.as_str() {
            "Int" => return Ty::Int,
            "Float" => return Ty::Float,
            "Bool" => return Ty::Bool,
            "String" => return Ty::Str,
            "Char" => return Ty::Char,
            "Decimal" => return Ty::Decimal,
            "Date" => return Ty::Date,
            // A program may have types of its own with these names.
            "Duration" if self.in_library || !self.names.types.contains_key(name) => return Ty::Duration,
            "Instant" if self.in_library || !self.names.types.contains_key(name) => return Ty::Instant,
            "Pointer" => return Ty::Pointer,
            "File" => return Ty::File,
            _ => {}
        }
        if let Some((sized, ..)) = SIZED.iter().find(|(n, ..)| n == name) {
            return Ty::Sized(sized);
        }
        match self.names.types.get(name).copied() {
            Some(Some(id)) => Ty::Named(id),
            Some(None) => Ty::Unknown,
            None if self.explain_hidden(name, span) => Ty::Unknown,
            None => {
                let mut known: Vec<&str> = vec!["Int", "Float", "Bool", "String", "Char", "Decimal", "Date", "Pointer", "Bytes", "Map", "Set", "Task", "Sender", "Receiver", "Mutex", "Atomic", "Buffer", "File"];
                known.extend(self.names.types.keys().map(String::as_str));
                let diag = Diag::new(span, format!("there is no type named `{name}`"));
                self.errors.push(suggest(diag, name, known));
                Ty::Unknown
            }
        }
    }

    fn resolve_fails(&mut self, fails: &[Type]) -> Vec<Ty> {
        let mut out = Vec::new();
        for written in fails {
            let ty = self.resolve(written);
            if !self.can_be_error(&ty) {
                let message = format!("`{}` cannot be an error", self.show(&ty));
                self.error_help(written.span, message, "use a `data` or `enum` type");
            } else if !out.contains(&ty) {
                out.push(ty);
            }
        }
        out
    }

    fn can_be_error(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Named(id) | Ty::Generic(id, _) => matches!(self.types[*id].kind, TypeKindInfo::Data(_) | TypeKindInfo::Enum(_)),
            Ty::Errors(_) | Ty::Unknown | Ty::Never => true,
            Ty::Param(_) => self.satisfies(ty, &Bound::Error),
            _ => false,
        }
    }

    /// The type parameters of a function, next to those that are there already.
    fn generics_of(&mut self, function: &Function) -> Generics {
        let mut errors = HashSet::new();
        function.fails.iter().for_each(|t| names_of_errors(t, true, &mut errors));
        function.params.iter().for_each(|p| names_of_errors(&p.ty, false, &mut errors));
        for generic in &function.generics {
            if self.body.generics.iter().any(|(n, _)| *n == generic.name.text) {
                self.error_help(generic.name.span, format!("the type already has a type parameter `{}`", generic.name.text), "choose another name");
            }
        }
        self.generics(&function.generics, &errors)
    }

    /// `errors` has the names that stand for errors.
    fn generics(&mut self, generics: &[Generic], errors: &HashSet<String>) -> Generics {
        for (i, generic) in generics.iter().enumerate() {
            if generics[..i].iter().any(|g| g.name.text == generic.name.text) {
                self.error(generic.name.span, format!("there are two type parameters named `{}`", generic.name.text));
            }
        }
        // A bound can mention any of them, as in `<T, S: Source<T>>`.
        let outer = self.body.generics.clone();
        let written = self.written.len();
        self.body.generics.extend(generics.iter().map(|g| (g.name.text.clone(), Vec::new())));
        let found: Generics = generics
            .iter()
            .map(|g| {
                let mut bounds: Vec<Bound> = g.bounds.iter().filter_map(|b| self.bound(&g.name.text, b)).collect();
                if errors.contains(&g.name.text) {
                    bounds.push(Bound::Error);
                }
                (g.name.text.clone(), bounds)
            })
            .collect();
        self.body.generics = outer;
        for written in &mut self.written[written..] {
            written.around.retain(|(name, _)| !found.iter().any(|(n, _)| n == name));
            written.around.extend(found.clone());
        }
        found
    }

    /// A trait such as `Add` or `Multiply<Float>`, for the type `of`, unless the program has its own with that name.
    fn law(&mut self, written: &Type, of: &Ty) -> Option<Ty> {
        let TypeKind::Named { path, args } = &written.kind else { return None };
        let [name] = &path[..] else { return None };
        let (_, id, _) = LAWS.iter().find(|(law, ..)| *law == name.text).filter(|_| !self.names.types.contains_key(&name.text))?;
        match &args[..] {
            [] if *id == MULTIPLY => Some(Ty::Generic(*id, vec![of.clone(), of.clone()])),
            [] => Some(Ty::Generic(*id, vec![of.clone()])),
            [by] if *id == MULTIPLY => {
                let by = self.element(by, "a type parameter");
                Some(Ty::Generic(*id, vec![of.clone(), by]))
            }
            _ => {
                self.error(written.span, format!("`{}` does not take these types in `< >`", name.text));
                Some(Ty::Unknown)
            }
        }
    }

    /// `of` is the type parameter that gets the bound.
    fn bound(&mut self, of: &str, ty: &Type) -> Option<Bound> {
        if let Some(Ty::Generic(id, args)) = self.law(ty, &Ty::Param(of.into())) {
            return Some(Bound::Trait(id, args));
        }
        if let TypeKind::Named { path, .. } = &ty.kind {
            match path[0].text.as_str() {
                "Eq" => return Some(Bound::Eq),
                "Hash" => return Some(Bound::Hash),
                "Ord" => return Some(Bound::Ord),
                "Number" if !self.names.types.contains_key("Number") => return Some(Bound::Number),
                "Sendable" => return Some(Bound::Sendable),
                _ => {}
            }
        }
        match self.resolve(ty) {
            Ty::Named(id) if matches!(self.types[id].kind, TypeKindInfo::Trait(_)) => Some(Bound::Trait(id, Vec::new())),
            Ty::Generic(id, args) if matches!(self.types[id].kind, TypeKindInfo::Trait(_)) => Some(Bound::Trait(id, args)),
            Ty::Unknown => None,
            other => {
                let message = format!("`{}` is not a trait", self.show(&other));
                self.error(ty.span, message);
                None
            }
        }
    }

    // ------------------------------------------------------------ Facts about types

    fn satisfies(&self, ty: &Ty, bound: &Bound) -> bool {
        self.satisfies_inner(ty, bound, &mut Vec::new())
    }

    fn satisfies_inner(&self, ty: &Ty, bound: &Bound, open: &mut Vec<Ty>) -> bool {
        if matches!(ty, Ty::Unknown | Ty::Never) {
            return true;
        }
        if let Ty::Param(name) = ty {
            let bounds = self.body.generics.iter().find(|(n, _)| n == name).map(|(_, b)| b.as_slice());
            return bounds.is_some_and(|b| b.contains(bound) || (*bound == Bound::Eq && b.iter().any(|b| matches!(b, Bound::Hash | Bound::Ord))) || (matches!(bound, Bound::Eq | Bound::Ord | Bound::Sendable | Bound::Any) && b.contains(&Bound::Number)));
        }
        match bound {
            Bound::Trait(id, args) => self.trait_of(ty, *id).is_some_and(|found| found == *args || found.iter().chain(args).any(Ty::is_unknown)),
            Bound::Any => true,
            Bound::Number => ty.is_number(),
            Bound::Error => self.can_be_error(ty),
            Bound::Sendable => self.unsendable(ty, &mut Vec::new()).is_none(),
            Bound::Ord => match ty {
                Ty::Str | Ty::Char | Ty::Date | Ty::Duration | Ty::Instant => true,
                Ty::Tuple(parts) => parts.iter().all(|t| self.satisfies_inner(t, bound, open)),
                _ => ty.is_number() || self.attached.iter().any(|a| a.ord.is_some() && self.belongs(a, ty).is_some()),
            },
            Bound::Eq | Bound::Hash => {
                let mut all = |types: &[Ty]| types.iter().all(|t| self.satisfies_inner(t, bound, open));
                match ty {
                    Ty::Float => *bound == Bound::Eq,
                    Ty::Func { .. } | Ty::Void | Ty::Errors(_) | Ty::Scope | Ty::Task(..) | Ty::Pipeline(..) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Mutex(_) | Ty::Actor(_) | Ty::Shared(..) | Ty::Atomic | Ty::Buffer(_) | Ty::File | Ty::Range => false,
                    Ty::List(a) | Ty::Set(a) | Ty::Optional(a) => all(&[(**a).clone()]),
                    Ty::Map(a, b) | Ty::Entry(a, b) => all(&[(**a).clone(), (**b).clone()]),
                    Ty::Tuple(ts) => all(ts),
                    Ty::Id(..) => true,
                    ty if self.entity_of(ty).is_some() => true,
                    Ty::Named(id) | Ty::Generic(id, _) => {
                        if open.contains(ty) || open.len() > MAX_INSIDE {
                            return true;
                        }
                        if matches!(self.types[*id].kind, TypeKindInfo::Trait(_)) {
                            return false;
                        }
                        open.push(ty.clone());
                        let result = self.held(ty).iter().all(|t| self.satisfies_inner(t, bound, open));
                        open.pop();
                        result
                    }
                    _ => true,
                }
            }
        }
    }

    /// What the type parameters of a trait stand for in the version of it that a type has, if it has the trait.
    fn trait_of(&self, ty: &Ty, id: usize) -> Option<Vec<Ty>> {
        if ty.id() == Some(id) {
            return Some(ty.args().to_vec());
        }
        if let Ty::Param(name) = ty {
            let (_, bounds) = self.body.generics.iter().find(|(n, _)| n == name)?;
            return bounds.iter().find_map(|b| if let Bound::Trait(i, args) = b { (*i == id).then(|| args.clone()) } else { None });
        }
        self.attached.iter().find_map(|a| {
            let (found, _) = a.traits.iter().find(|(t, _)| t.id() == Some(id))?;
            if id == ITERATE && self.next_of(a).is_none_or(|f| !self.functions[f].decl.fails.is_empty()) {
                return None;
            }
            let known = self.belongs(a, ty)?;
            Some(found.args().iter().map(|t| t.fill(&known)).collect())
        })
    }

    /// Whether it is a number type, or a type parameter that stands for one.
    fn is_numeric(&self, ty: &Ty) -> bool {
        ty.is_number() || self.is_open_number(ty)
    }

    fn is_open_number(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Param(_)) && self.satisfies(ty, &Bound::Number)
    }

    /// Notes that this code must know what number type a type parameter stands for.
    fn asks(&mut self, ty: &Ty, span: Span) {
        if self.is_open_number(ty) {
            let name = self.show(ty);
            self.effects[self.body.node].asks.get_or_insert((span, name));
        }
    }

    /// Notes what number types the type parameters of something that is called stand for. `node` is its place in `effects`.
    fn tells(&mut self, known: &Known, node: Option<usize>, span: Span) {
        let all: Vec<(String, Ty)> = known.iter().filter(|(_, ty)| self.is_numeric(ty)).map(|(n, ty)| (n.clone(), ty.clone())).collect();
        if let Some(node) = node
            && let Some((_, open)) = all.iter().find(|(_, ty)| matches!(ty, Ty::Param(_)))
        {
            let open = self.show(open);
            self.effects[self.body.node].open_calls.push((node, span, open));
        }
        if !all.is_empty() {
            self.kinds.insert(span, all);
        }
    }

    /// Whether a value of this type may contain a function that is not known to be pure.
    fn holds_function(&self, ty: &Ty, open: &mut Vec<Ty>) -> bool {
        let mut named = Vec::new();
        let direct = ty.any(&mut |t| {
            if t.id().is_some() {
                named.push(t.clone());
            }
            matches!(t, Ty::Func { pure: false, .. })
        });
        direct
            || named.into_iter().any(|ty| {
                if open.contains(&ty) || open.len() > MAX_INSIDE {
                    return false;
                }
                // Reading an entity's field, or calling a trait, is judged where it happens.
                let parts = self.held(&ty);
                open.push(ty);
                parts.iter().any(|t| self.holds_function(t, open))
            })
    }

    /// Whether a value of type `from` can be used where `to` is expected.
    fn fits(&self, from: &Ty, to: &Ty) -> bool {
        if from == to || from.is_unknown() || to.is_unknown() || *from == Ty::Never {
            return true;
        }
        match (from, to) {
            (Ty::None, Ty::Optional(_)) => true,
            (Ty::Optional(from), Ty::Optional(to)) => self.fits(from, to),
            (_, Ty::Optional(to)) => self.fits(from, to),
            (Ty::Tuple(a), Ty::Tuple(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| self.fits(a, b)),
            // Functions are the same if they have the same errors in another order.
            (Ty::List(a), Ty::List(b)) if matches!((&**a, &**b), (Ty::Func { .. }, Ty::Func { .. })) => self.fits(a, b) && self.fits(b, a),
            // A `Result` that can hold fewer errors can be used where more are expected.
            (Ty::Generic(RESULT, a), Ty::Generic(RESULT, b)) => {
                let all = |ty: &Ty| if let Ty::Errors(all) = ty { all.clone() } else { vec![ty.clone()] };
                a[0] == b[0] && all(&a[1]).iter().all(|e| all(&b[1]).contains(e))
            }
            (Ty::Func { pure: pa, sendable: sa, params: a, result: ra, fails: fa }, Ty::Func { pure: pb, sendable: sb, params: b, result: rb, fails: fb }) => {
                (*pa || !pb) && (*sa || !sb) && a == b && (**rb == Ty::Void || self.fits(ra, rb)) && fa.iter().all(|f| fb.contains(f))
            }
            (Ty::Task(a, fa), Ty::Task(b, fb)) => (**b == Ty::Void || self.fits(a, b)) && fa.iter().all(|f| fb.contains(f)),
            (_, Ty::Named(id) | Ty::Generic(id, _)) if matches!(self.types[*id].kind, TypeKindInfo::Trait(_)) => {
                self.satisfies(from, &Bound::Trait(*id, to.args().to_vec()))
            }
            _ => false,
        }
    }

    /// The single type that covers both, if there is one.
    fn join(&self, a: &Ty, b: &Ty) -> Option<Ty> {
        if *a == Ty::Never || *b == Ty::Never {
            Some(if *a == Ty::Never { b.clone() } else { a.clone() })
        } else if a.is_unknown() || b.is_unknown() {
            Some(Ty::Unknown)
        } else if self.fits(a, b) {
            Some(b.clone())
        } else if self.fits(b, a) {
            Some(a.clone())
        } else if *a == Ty::None || *b == Ty::None {
            Some(if *a == Ty::None { b.clone() } else { a.clone() }.optional())
        } else if let (Ty::Func { pure: ea, sendable: sa, params: pa, result: ra, fails: fa }, Ty::Func { pure: eb, sendable: sb, params: pb, result: rb, fails: fb }) = (a, b)
            && pa == pb
        {
            // Functions that differ in their errors, as in a list of them.
            let more = fb.iter().filter(|f| !fa.contains(f));
            let fails = fa.iter().chain(more).cloned().collect();
            Some(Ty::Func { pure: *ea && *eb, sendable: *sa && *sb, params: pa.clone(), result: Box::new(self.join(ra, rb)?), fails })
        } else {
            None
        }
    }

    // ------------------------------------------------------------ Functions

    /// Checks a function's body, once.
    /// `data` that C code reads or fills in.
    fn check_foreign_data(&mut self, decl: &TypeDecl, attributes: &[Name]) {
        use crate::foreign::{Role, c_type};
        for attribute in attributes.iter().filter(|a| a.text != "utf16") {
            self.error(attribute.span, format!("there is no attribute `@{}` for `data`", attribute.text));
        }
        if decl.header.is_empty() {
            self.error(decl.name.span, "`data` for C needs a field");
        }
        let Some(TypeKindInfo::Data(fields)) = self.type_id(&decl.name).map(|id| &self.types[id].kind) else { return };
        let fields: Vec<Ty> = fields.iter().map(|f| f.ty.clone()).collect();
        let mut has_text = false;
        for (param, ty) in decl.header.iter().zip(&fields) {
            match c_type(&self.types, ty, Role::Field) {
                Ok(found) => has_text |= found.has_text(),
                Err(help) => {
                    has_text = true;
                    self.error_help(param.ty.span, format!("C cannot take or give `{}` like this", self.show(ty)), help);
                }
            }
            if let Some((size, span)) = param.room {
                if *ty != Ty::Str && *ty != Ty::Unknown {
                    self.error_help(span, "only a `String` has a size", "remove the brackets");
                } else if !(1..=crate::foreign::MAX_FIELD).contains(&size) {
                    self.error(span, format!("the size is from 1 to {}", crate::foreign::MAX_FIELD));
                }
            }
        }
        if let Some(wide) = attributes.iter().find(|a| a.text == "utf16")
            && !has_text
        {
            self.error_help(wide.span, format!("`{}` has no text", decl.name.text), "remove `@utf16`");
        }
    }

    /// A C function has only what C has.
    fn check_foreign(&mut self, decl: &Function, signature: &Signature) {
        let span = decl.name.span;
        for attribute in decl.attributes.iter().filter(|a| !["blocking", "utf16"].contains(&a.text.as_str())) {
            self.error(attribute.span, format!("there is no attribute `@{}` for foreign code", attribute.text));
        }
        if decl.result == ResultType::Inferred {
            self.error_help(span, "foreign code states its result", "replace `func` with the type, or `void`");
            return;
        }
        if !decl.generics.is_empty() {
            self.error(span, "foreign code cannot have type parameters");
        }
        if !decl.fails.is_empty() {
            self.error_help(span, "foreign code cannot fail with an error", "write a function that calls it and checks the result");
        }
        for param in decl.params.iter().filter(|p| p.default.is_some()) {
            self.error(param.name.span, "a parameter of foreign code cannot have a default");
        }
        if let Some(symbol) = &decl.symbol
            && (symbol.text.is_empty() || symbol.text.contains('\0'))
        {
            self.error(symbol.span, "this is not the name of a C function");
        }
        use crate::foreign::{Role, c_type};
        let mut parts: Vec<(Span, Ty, Role)> = Vec::new();
        for (param, info) in decl.params.iter().zip(&signature.params) {
            let role = match param.passing {
                Passing::Plain => Role::Value,
                Passing::Keep => Role::Kept,
                Passing::In => Role::In,
                Passing::Ref => Role::Changed,
            };
            parts.push((param.ty.span, info.ty.clone(), role));
        }
        let mut results: Vec<Ty> = crate::foreign::result_types(decl, &signature.result).into_iter().cloned().collect();
        if let ResultType::Type(t) = &decl.result {
            parts.push((t.span, results.remove(0), Role::Result));
        }
        for (out, ty) in decl.outs.iter().zip(&results).filter(|(o, _)| o.changes.is_none()) {
            parts.push((out.ty.span, ty.clone(), if out.size.is_some() { Role::Value } else { Role::Out }));
        }
        let mut has_text = false;
        for (span, ty, role) in &parts {
            match c_type(&self.types, ty, *role) {
                Ok(found) => has_text |= found.has_text(),
                Err(help) => {
                    has_text = true;
                    self.error_help(*span, format!("C cannot take or give `{}` like this", self.show(ty)), help);
                }
            }
        }
        if let Some(wide) = decl.attributes.iter().find(|a| a.text == "utf16")
            && !has_text
        {
            self.error_help(wide.span, format!("`{}` has no text", decl.name.text), "remove `@utf16`");
        }
        for (i, (out, ty)) in decl.outs.iter().zip(&results).enumerate().filter(|(_, (o, _))| o.changes.is_none()) {
            let twin = decl.params.iter().map(|p| &p.name).chain(decl.outs[..i].iter().map(|o| &o.name)).any(|n| n.text == out.name.text);
            if twin {
                self.error(out.name.span, format!("there are two parameters named `{}`", out.name.text));
            }
            let text = c_type(&self.types, ty, Role::Result).is_ok_and(|c| c.has_text());
            match &out.size {
                None if text => {
                    let help = format!("name the parameter with its size, as in `out String {}[size]`; use `out Pointer?` if C gives an address of text", out.name.text);
                    self.error_help(out.name.span, "C needs to know how much text fits", help);
                }
                Some(size) if !text => self.error_help(size.span, "only a `String` has a size", "remove the brackets"),
                Some(_) if ty.is_optional() => self.error_help(out.ty.span, "text that C fills in is never missing", "remove the `?`"),
                Some(size) => {
                    let found = decl.params.iter().zip(&signature.params).find(|(p, _)| p.name.text == size.text);
                    if !matches!(found, Some((_, ParamInfo { ty: Ty::Sized(_) | Ty::Unknown, .. }))) {
                        self.error_help(size.span, format!("`{}` is not a parameter with a whole number", size.text), "add one, as in `Int32 size`");
                    }
                }
                None => {}
            }
        }
    }

    fn complete(&mut self, id: usize) {
        if self.functions[id].state != State::Waiting {
            return;
        }
        self.functions[id].state = State::Checking;
        let (decl, owner, visibility) = (self.functions[id].decl, self.functions[id].owner.clone(), self.functions[id].visibility);
        let node = self.functions[id].node;
        let declared_in = self.functions[id].module;
        let module = self.enter(declared_in);
        if visibility != Visibility::Private && decl.result == ResultType::Inferred {
            self.error_help(decl.name.span, format!("a `{}` function states its result", visibility.word()), "replace `func` with the type, or `void`");
        }
        let outer = std::mem::replace(&mut self.body, Body { this: owner, node, ..Body::default() });
        self.body.generics = self.functions[id].outer.clone();
        let generics = self.generics_of(decl);
        self.body.generics.extend(generics.clone());
        let params = self.params(&decl.params, "parameter");
        if decl.memo.is_some() {
            self.check_memo(decl, &params);
        }
        self.functions[id].params = params.clone();
        let stated = match &decl.result {
            ResultType::Inferred => None,
            ResultType::Void => Some(Ty::Void),
            ResultType::Type(t) => Some(self.resolve(t)),
        };
        let outs: Vec<Ty> = decl.outs.iter().map(|o| o.changes.map_or_else(|| self.resolve(&o.ty), |i| params[i].ty.clone())).collect();
        let stated = if outs.is_empty() { stated } else { stated.map(|t| crate::foreign::whole_result(t, outs)) };
        let fails = self.resolve_fails(&decl.fails);
        let name = decl.name.text.clone();
        let mut signature = Signature {
            name,
            generics,
            params: params.clone(),
            result: stated.clone().unwrap_or(Ty::Unknown),
            fails: fails.clone(),
            passes_errors: false,
        };
        if stated.is_some() {
            self.functions[id].signature = Some(signature.clone());
        }
        if self.functions[id].foreign.is_some() {
            self.check_foreign(decl, &signature);
        }
        let action = self.functions[id].action;
        if action.is_some() {
            for (param, info) in decl.params.iter().zip(&params) {
                if self.holds_function(&info.ty, &mut Vec::new()) {
                    let help = "a function could do something that cannot be undone; one marked `pure`, as in `pure (Int) => Int`, cannot";
                    self.error_help(param.name.span, "an action cannot take a function", help);
                }
            }
        }
        for (param, info) in decl.params.iter().zip(&params) {
            if let Some(default) = &param.default {
                self.check(default, &info.ty);
            }
        }
        if let Some(body) = &decl.body {
            let quiet = self.functions[id].in_trait;
            for (param, info) in decl.params.iter().zip(params) {
                self.declare(&param.name, info.ty, Kind::Parameter);
                self.body.locals.last_mut().unwrap().used |= quiet;
            }
            if let Some((when, when_node)) = action {
                if let Some(when) = when {
                    self.body.node = when_node;
                    self.body.exits.allowed = Some(Vec::new());
                    self.check(when, &Ty::Bool);
                    let (yes, _) = self.learn(when);
                    self.body.present.extend(yes);
                    self.body.node = node;
                }
                self.body.in_action = true;
                self.changes(decl.name.span, "is an action".into());
            }
            let allowed = stated.is_some().then_some(fails);
            self.body.exits = Exits { expected: stated.clone(), allowed, ..Exits::default() };
            let (result, fails) = self.function_body(body, decl.name.span);
            self.close_scope(0);
            if stated.is_none() {
                signature.result = result;
                signature.fails = fails;
                if action.is_some() {
                    for name in ["NotAllowed", "RuleBroken"] {
                        let error = Ty::Named(self.names.types[name].expect("a built-in type"));
                        if !signature.fails.contains(&error) {
                            signature.fails.push(error);
                        }
                    }
                }
            }
        }
        self.body = outer;
        self.functions[id].signature = Some(signature);
        self.functions[id].state = State::Done;
        self.enter(module);
    }

    /// Checks that the results of a function can be remembered.
    fn check_memo(&mut self, decl: &Function, params: &[ParamInfo]) {
        let this = self.body.this.clone();
        let all = params.iter().zip(&decl.params).map(|(info, p)| (format!("`{}`", p.name.text), info.ty.clone(), p.name.span));
        for (name, ty, span) in all.chain(this.map(|ty| ("the value that this belongs to".to_string(), ty, decl.name.span))) {
            if self.holds_entity(&ty, &mut Vec::new()) {
                self.error_help(span, format!("{name} is or holds an entity, which can change, so old results could be wrong"), "pass the values that it needs instead");
            } else if !self.satisfies(&ty, &Bound::Hash) {
                let message = format!("{name} is `{}`, which cannot be a key, so its results cannot be remembered", self.show(&ty));
                self.error(span, message);
            }
        }
    }

    /// Whether a value of this type can change, or holds something that can.
    fn can_change(&self, ty: &Ty, open: &mut Vec<Ty>) -> bool {
        let mut named = Vec::new();
        let direct = ty.any(&mut |t| {
            named.extend(t.id().map(|_| t.clone()));
            self.entity_of(t).is_some()
                || matches!(t, Ty::Buffer(_) | Ty::Mutex(_) | Ty::Atomic | Ty::Actor(_) | Ty::Shared(..) | Ty::File | Ty::Task(..) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Pipeline(..) | Ty::Pointer | Ty::Generic(ITERATE, _))
                // A function can hold anything, and so can what is known only by its trait.
                || matches!(t, Ty::Func { .. })
                || t.id().is_some_and(|id| matches!(self.types[id].kind, TypeKindInfo::Trait(_)))
        });
        direct
            || named.into_iter().any(|ty| {
                if open.contains(&ty) || open.len() > MAX_INSIDE {
                    return false;
                }
                let parts = self.held(&ty);
                open.push(ty);
                parts.iter().any(|t| self.can_change(t, open))
            })
    }

    fn holds_entity(&self, ty: &Ty, open: &mut Vec<Ty>) -> bool {
        let mut named = Vec::new();
        let direct = ty.any(&mut |t| {
            named.extend(t.id().map(|_| t.clone()));
            self.entity_of(t).is_some()
        });
        direct
            || named.into_iter().any(|ty| {
                if open.contains(&ty) || open.len() > MAX_INSIDE {
                    return false;
                }
                let parts = self.held(&ty);
                open.push(ty);
                parts.iter().any(|t| self.holds_entity(t, open))
            })
    }

    /// Checks the body of a function or closure. `self.body.exits` says what is expected.
    fn function_body(&mut self, body: &Body_, name: Span) -> (Ty, Vec<Ty>) {
        self.body.left = false;
        match body {
            Body_::Expr(value) => {
                let expected = self.body.exits.expected.clone();
                let ty = match &expected {
                    Some(Ty::Void) => {
                        self.expr(value, None);
                        Ty::Void
                    }
                    Some(ty) => {
                        self.check(value, ty);
                        ty.clone()
                    }
                    None => self.expr(value, None),
                };
                (ty, std::mem::take(&mut self.body.exits.fails))
            }
            Body_::Block(block) => {
                let mut closure_names = HashSet::new();
                assigned_in_block(block, false, true, &mut closure_names);
                self.body.unstable.extend(closure_names);
                self.block(block);
                let left = self.body.left;
                let exits = &mut self.body.exits;
                let fails = std::mem::take(&mut exits.fails);
                let result = match (&exits.expected, exits.seen.take()) {
                    (Some(ty), _) => ty.clone(),
                    (None, Some(ty)) => ty,
                    (None, None) => {
                        return (if left { Ty::Never } else { Ty::Void }, fails);
                    }
                };
                if !left && !matches!(result, Ty::Void | Ty::Unknown) {
                    let message = format!("not every path returns a `{}`", self.show(&result));
                    self.error_help(name, message, "add a `return` at the end");
                }
                (result, fails)
            }
        }
    }

    /// The signature of a function, working it out if it is inferred.
    fn signature(&mut self, id: usize, span: Span) -> Signature {
        if self.functions[id].signature.is_none() {
            if self.functions[id].state == State::Checking {
                let name = self.functions[id].decl.name.text.clone();
                if self.functions[id].action.is_some() {
                    self.error_help(span, format!("the action `{name}` calls itself"), "move the repeated part into a function or a loop");
                } else {
                    self.error_help(span, format!("`{name}` calls itself, so its result cannot be inferred"), "replace `func` with the return type");
                }
                let params = self.functions[id].params.clone();
                return Signature { name, generics: Vec::new(), params, result: Ty::Unknown, fails: vec![Ty::Unknown], passes_errors: false };
            }
            self.complete(id);
        }
        self.functions[id].signature.clone().expect("completed above")
    }

    /// The signature of a function that has no body, from a trait or the library.
    fn bare_signature(&mut self, function: &Function, library: bool) -> Signature {
        if library {
            self.in_library = true;
            // Places in the prelude mean nothing in the user's file.
            let notes = std::mem::take(&mut self.notes);
            // The library means its own `Order`, even if the program has another.
            let own: Vec<_> = common_names().into_iter().map(|(name, id)| (name, self.names.types.insert(name.into(), Some(id)))).collect();
            let written = self.written.len();
            let signature = self.bare_signature_inner(function, true);
            self.written.truncate(written);
            for (name, own) in own {
                match own {
                    Some(own) => drop(self.names.types.insert(name.into(), own)),
                    None => drop(self.names.types.remove(name)),
                }
            }
            self.in_library = false;
            self.notes = notes;
            return signature;
        }
        self.bare_signature_inner(function, false)
    }

    fn bare_signature_inner(&mut self, function: &Function, library: bool) -> Signature {
        let outer = self.body.generics.clone();
        if library {
            // The parameters of the receiving type, such as `T` of a list.
            self.body.generics.clear();
            self.body.generics.extend(["T", "K", "V"].map(|n| (n.to_string(), vec![Bound::Hash])));
            self.body.generics.push(("E".into(), vec![Bound::Error]));
        }
        let generics = if library {
            let mut errors = HashSet::new();
            function.params.iter().for_each(|p| names_of_errors(&p.ty, false, &mut errors));
            self.generics(&function.generics, &errors)
        } else {
            self.generics_of(function)
        };
        self.body.generics.extend(generics.clone());
        let mut params = Vec::new();
        for p in &function.params {
            let ty = self.parameter_type(&p.ty);
            params.push(ParamInfo { name: p.name.text.clone(), ty, has_default: p.default.is_some() });
        }
        let result = match &function.result {
            ResultType::Type(t) => self.resolve(t),
            _ => Ty::Void,
        };
        let fails = self.resolve_fails(&function.fails);
        self.body.generics = outer;
        Signature { name: function.name.text.clone(), generics, params, result, fails, passes_errors: library && !has_attribute(function, "keeps_errors") && !has_attribute(function, "lazy") }
    }

    fn check_traits(&mut self) {
        for i in 0..self.attached.len() {
            let module = self.attached[i].module;
            self.enter(module);
            let ty = self.attached[i].ty.clone();
            self.body.generics = self.attached[i].generics.clone();
            if let Some(span) = self.attached[i].ord {
                self.check_order(i, &ty, span);
            }
            for (written, span) in self.attached[i].traits.clone() {
                let Some(id) = written.id() else { continue };
                let TypeKindInfo::Trait(wanted) = self.types[id].kind else { continue };
                for function in wanted {
                    let found = self.attached[i]
                        .functions
                        .iter()
                        .copied()
                        .find(|f| self.functions[*f].decl.name.text == function.name.text)
                        // The type may have it from another place.
                        .or_else(|| self.attached.iter().filter(|a| a.ty == ty).flat_map(|a| &a.functions).copied().find(|f| self.functions[*f].decl.name.text == function.name.text));
                    let (type_name, trait_name) = (self.show(&ty), self.show(&written));
                    if found.is_none() && function.body.is_some() {
                        // Reported once, at the later of the two.
                        let mut others = self.attached.iter().filter(|a| a.ty == ty).flat_map(|a| &a.traits).filter(|(t, at)| *t != written && at.start < span.start);
                        let twin = others.find(|(t, _)| {
                            let kind = t.id().map(|id| &self.types[id].kind);
                            matches!(kind, Some(TypeKindInfo::Trait(all)) if all.iter().any(|f| f.name.text == function.name.text && f.body.is_some()))
                        });
                        if let Some((twin, _)) = twin {
                            let message = format!("`{type_name}` gets `{}` from both `{trait_name}` and `{}`", function.name.text, self.show(twin));
                            let help = format!("add `{}`", self.write_signature(function, &written));
                            self.error_help(span, message, help);
                        }
                        continue;
                    }
                    let Some(found) = found else {
                        let help = format!("add `{}`", self.write_signature(function, &written));
                        self.error_help(
                            span,
                            format!("`{type_name}` has no `{}`, which `{trait_name}` needs", function.name.text),
                            help,
                        );
                        continue;
                    };
                    let want = self.trait_signature(function, &written);
                    let have = self.signature(found, span);
                    let types = |s: &Signature| s.params.iter().map(|p| p.ty.clone()).collect::<Vec<_>>();
                    let same = types(&want) == types(&have)
                        && self.fits(&have.result, &want.result)
                        // A `next` that can fail works in `for x in try ...`, and nowhere else.
                        && (id == ITERATE || have.fails.iter().all(|f| want.fails.contains(f)));
                    let unclear = want.result.is_unknown() || have.result.is_unknown();
                    if !same && !unclear {
                        let at = self.functions[found].decl.name.span;
                        let help = format!("write `{}`", self.write_signature(function, &written));
                        self.error_help(at, format!("`{}` does not match `{trait_name}`", have.name), help);
                    }
                }
            }
        }
        self.body.generics.clear();
    }

    /// Checks a type that says `: Ord`.
    fn check_order(&mut self, i: usize, ty: &Ty, span: Span) {
        let name = self.show(ty);
        let written = self.attached[i].functions.iter().copied().find(|f| self.functions[*f].decl.name.text == "compare");
        let Some(written) = written else {
            if let Some(part) = self.held(ty).into_iter().find(|t| !self.satisfies(t, &Bound::Ord)) {
                let message = format!("`{name}` cannot have an order, because `{}` in it has none", self.show(&part));
                self.error_help(span, message, format!("write `Order compare({name} other)`, which decides"));
            }
            return;
        };
        if !self.satisfies(ty, &Bound::Eq) {
            return self.error_help(span, format!("`{name}` cannot have an order, because its values cannot be compared"), "leave out what holds a function or a running task");
        }
        let signature = self.signature(written, span);
        let fits = matches!(&signature.params[..], [p] if p.ty == *ty) && signature.result == Ty::Named(ORDER) && signature.fails.is_empty() && signature.generics.is_empty();
        if !fits && !signature.result.is_unknown() {
            let at = self.functions[written].decl.name.span;
            self.error_help(at, "`compare` does not fit `Ord`", format!("write `Order compare({name} other)`"));
        }
    }

    /// The signature of a trait's function as the trait writes it.
    fn trait_function(&mut self, function: &Function) -> Signature {
        let is_it = |t: &TypeInfo| matches!(t.kind, TypeKindInfo::Trait(all) if all.iter().any(|f| std::ptr::eq(f, function)));
        let whole = self.types.iter().position(is_it).map_or(Ty::Unknown, |id| self.whole_type(id));
        self.trait_signature(function, &whole)
    }

    /// The signature of a trait's function in one version of the trait.
    fn trait_signature(&mut self, function: &Function, of: &Ty) -> Signature {
        let Some(id) = of.id() else { return self.bare_signature(function, false) };
        // It mentions the trait's own type parameters, and not those of the code that uses it.
        let outer = std::mem::replace(&mut self.body.generics, self.types[id].generics.clone());
        let signature = if id == ITERATE || LAWS.iter().any(|(_, law, _)| *law == id) {
            // Places in the prelude mean nothing in the user's file.
            let notes = std::mem::take(&mut self.notes);
            let signature = self.bare_signature(function, false);
            self.notes = notes;
            signature
        } else {
            self.bare_signature(function, false)
        };
        self.body.generics = outer;
        fill_signature(signature, &self.types[id].known(of.args()))
    }

    /// Checks what the type parameters of written types stand for.
    fn check_written(&mut self) {
        for Written { ty, span, around } in std::mem::take(&mut self.written) {
            let Ty::Generic(id, args) = &ty else { continue };
            self.body.generics = around;
            for ((name, bounds), arg) in self.types[*id].generics.clone().iter().zip(args) {
                if matches!(arg, Ty::Errors(all) if !all.is_empty()) && *id != RESULT && !bounds.contains(&Bound::Error) {
                    self.error_help(span, format!("`{name}` of `{}` stands for one type", self.types[*id].name), ONE_TYPE);
                    continue;
                }
                let known = self.types[*id].known(args);
                let bounds: Vec<Bound> = bounds.iter().map(|b| fill_bound(b, &known)).collect();
                self.check_bounds(&self.types[*id].name.clone(), name, &bounds, arg, span);
            }
        }
        self.body.generics.clear();
    }

    fn write_signature(&mut self, function: &Function, of: &Ty) -> String {
        let signature = self.trait_signature(function, of);
        let params: Vec<String> =
            signature.params.iter().map(|p| format!("{} {}", self.show(&p.ty), p.name)).collect();
        let fails = match signature.fails.as_slice() {
            [] => String::new(),
            fails => format!(" fails {}", self.show_all(fails)),
        };
        format!("{} {}({}){fails}", self.show(&signature.result), signature.name, params.join(", "))
    }

    fn check_computed(&mut self) {
        for i in 0..self.attached.len() {
            let module = self.attached[i].module;
            self.enter(module);
            for j in 0..self.attached[i].computed.len() {
                let owner = self.attached[i].ty.clone();
                let Computed { ty, value, node, .. } = &self.attached[i].computed[j];
                let (ty, value, node) = (ty.clone(), *value, *node);
                let generics = self.attached[i].generics.clone();
                self.fresh_body(node, Some(owner), Some(Vec::new()), |c| {
                    c.body.generics = generics;
                    c.check(value, &ty);
                });
            }
        }
    }

    /// Checks code that is not a function, such as a test. `allowed` lists the errors that may leave it.
    fn fresh_body(&mut self, node: usize, this: Option<Ty>, allowed: Option<Vec<Ty>>, run: impl FnOnce(&mut Self)) {
        let exits = Exits { expected: Some(Ty::Void), allowed, ..Exits::default() };
        let outer = std::mem::replace(&mut self.body, Body { this, node, exits, ..Body::default() });
        run(self);
        self.close_scope(0);
        self.body = outer;
    }

    fn check_item(&mut self, item: &'a Item) {
        let node = self.node();
        match &item.kind {
            ItemKind::Const { ty, name, value } => {
                let ty = self.resolve(ty);
                self.must_be_pure.push((node, value.span, "a constant".into()));
                self.runs_early.push(node);
                self.in_const = true;
                self.fresh_body(node, None, Some(Vec::new()), |c| c.check(value, &ty));
                self.in_const = false;
                if let Some(Global::Constant(id)) = self.globals.get(&name.span).copied() {
                    let is_fixed = !self.can_change(&ty, &mut Vec::new());
                    self.constant_names.resize(self.constants.len(), (String::new(), false));
                    self.constant_names[id] = (name.text.clone(), is_fixed);
                }
            }
            // `check_entry` looks at those of the entry file.
            ItemKind::Stmt(stmt) if self.module != 0 && matches!(stmt.kind, StmtKind::Assert { .. }) => {
                self.must_be_pure.push((node, stmt.span, "an `assert` outside functions".into()));
                self.runs_early.push(node);
                self.asserts.push((node, stmt));
                self.fresh_body(node, None, Some(Vec::new()), |c| c.stmt(stmt));
            }
            ItemKind::Data(decl) => {
                let generics = self.type_id(&decl.name).map_or(Vec::new(), |id| self.types[id].generics.clone());
                self.check_defaults(node, &generics, &decl.header);
                self.check_entity(&decl.name, &decl.members);
                if let Some(attributes) = &decl.foreign {
                    if let Some(rule) = decl.members.iter().find(|m| matches!(m.kind, MemberKind::Rule { .. })) {
                        self.error(rule.span, "`data` for C cannot have rules, because C can fill in anything");
                    }
                    self.check_foreign_data(decl, attributes);
                }
            }
            ItemKind::Entity(TypeDecl { name, header, members, .. }) => {
                let generics = self.type_id(name).map_or(Vec::new(), |id| self.types[id].generics.clone());
                self.check_defaults(node, &generics, header);
                self.check_entity(name, members);
            }
            ItemKind::Store { name, members, .. } => self.check_entity(name, members),
            ItemKind::Enum { name, variants, .. } => {
                let generics = self.type_id(name).map_or(Vec::new(), |id| self.types[id].generics.clone());
                for variant in variants {
                    self.check_defaults(node, &generics, &variant.fields);
                }
            }
            ItemKind::Trait { name, functions, .. } => {
                let generics = self.type_id(name).map_or(Vec::new(), |id| self.types[id].generics.clone());
                for function in functions {
                    if function.result == ResultType::Inferred {
                        self.error_help(function.name.span, "a trait function states its result", "replace `func` with the type, or `void`");
                    }
                    self.body.generics = generics.clone();
                    self.bare_signature(function, false);
                    self.body.generics.clear();
                    self.check_defaults(node, &generics, &function.params);
                }
            }
            ItemKind::Test { inputs, body, .. } => self.fresh_body(node, None, None, |c| {
                for (input, info) in inputs.iter().zip(c.params(inputs, "input")) {
                    c.declare(&input.name, info.ty, Kind::Parameter);
                }
                c.function_body_of(body);
            }),
            _ => {}
        }
    }

    fn check_entity(&mut self, name: &Name, members: &'a [Member]) {
        let Some(id) = self.type_id(name) else { return };
        let (this, generics) = (Some(self.whole_type(id)), self.types[id].generics.clone());
        for member in members {
            let node = self.node();
            match &member.kind {
                MemberKind::Field { ty, name, value: Some(value), .. } if self.entity(id).is_some() => {
                    self.body.generics = generics.clone();
                    let ty = self.resolve(ty);
                    self.body.generics.clear();
                    self.must_be_pure.push((node, name.span, format!("the starting value of `{}`", name.text)));
                    self.fresh_body(node, None, Some(Vec::new()), |c| {
                        c.body.generics = generics.clone();
                        c.check(value, &ty);
                    });
                }
                MemberKind::Rule { condition, .. } => {
                    self.must_be_pure.push((node, condition.span, "a rule".into()));
                    if self.entity(id).is_none() {
                        self.must_read_own.push((node, condition.span));
                    }
                    self.fresh_body(node, this.clone(), Some(Vec::new()), |c| {
                        c.body.generics = generics.clone();
                        c.check(condition, &Ty::Bool);
                    });
                }
                _ => {}
            }
        }
    }

    fn function_body_of(&mut self, block: &Block) {
        assigned_in_block(block, false, true, &mut self.body.unstable);
        self.block(block);
    }

    fn check_defaults(&mut self, node: usize, generics: &Generics, params: &'a [Param]) {
        for param in params {
            if let Some(default) = &param.default {
                self.fresh_body(node, None, Some(Vec::new()), |c| {
                    c.body.generics = generics.clone();
                    let ty = c.resolve(&param.ty);
                    c.check(default, &ty);
                });
            }
        }
    }

    /// The entry file's statements run as one body, from top to bottom.
    fn check_entry(&mut self, file: &'a File) {
        let node = self.node();
        let statements = || {
            file.items.iter().filter_map(|item| match &item.kind {
                ItemKind::Stmt(stmt) => Some(stmt),
                _ => None,
            })
        };
        self.fresh_body(node, None, None, |c| {
            c.body.is_entry = true;
            for stmt in statements() {
                assigned_in_stmt(stmt, false, true, &mut c.body.unstable);
            }
            for stmt in statements() {
                if !matches!(stmt.kind, StmtKind::Assert { .. }) {
                    c.stmt(stmt);
                    continue;
                }
                // One that uses only constants is checked while compiling, and any other when the program gets there.
                let own = c.node();
                let outer = std::mem::replace(&mut c.body.node, own);
                c.uses_outer = Some((c.body.locals.len(), false));
                c.stmt(stmt);
                c.body.node = outer;
                if let Some((_, false)) = c.uses_outer.take() {
                    c.asserts.push((own, stmt));
                }
            }
        });
    }

    /// Number literals take their type from the call in generic code, so they cannot be where no call says it.
    fn check_asked(&mut self) {
        // A trait's function is found while the program runs.
        for attached in &self.attached {
            let mut all: Vec<Vec<&str>> = attached.traits.iter().filter_map(|(written, _)| match &self.types[written.id()?].kind {
                TypeKindInfo::Trait(all) => Some(all.iter().map(|f| f.name.text.as_str()).collect()),
                _ => None,
            }).collect();
            all.extend(attached.ord.map(|_| vec!["compare"]));
            for wanted in all {
                let same = self.attached.iter().filter(|a| a.ty == attached.ty).flat_map(|a| &a.functions);
                for id in same.filter(|id| wanted.contains(&self.functions[**id].decl.name.text.as_str())) {
                    self.told.remove(&self.functions[*id].node);
                }
            }
        }
        loop {
            let found = self.effects.iter().enumerate().filter(|(_, e)| e.asks.is_none()).find_map(|(i, e)| {
                let (_, span, name) = e.open_calls.iter().find(|(node, ..)| self.effects[*node].asks.is_some())?;
                Some((i, *span, name.clone()))
            });
            let Some((i, span, name)) = found else { break };
            self.effects[i].asks = Some((span, name));
        }
        let unknown: Vec<(Span, String)> = self.effects.iter().enumerate().filter(|(i, _)| !self.told.contains(i)).filter_map(|(_, e)| e.asks.clone()).collect();
        for (span, name) in unknown {
            let help = "only functions that are called directly know it; calculate with a value instead, as in `x + 1`, or take the number as a parameter";
            self.error_help(span, format!("which number type `{name}` stands for is not known here"), help);
        }
        for (node, span, name) in std::mem::take(&mut self.must_not_ask) {
            if self.effects[node].asks.is_some() {
                self.error_help(span, format!("`{name}` must be called, because its number type depends on the call"), format!("wrap it, as in `() => {name}()`"));
            }
        }
    }

    fn check_purity(&mut self) {
        self.check_asked();
        for node in std::mem::take(&mut self.runs_early) {
            let found: Vec<(Span, String)> = self.effects[node].calls.iter().filter(|(called, ..)| {
                self.functions.iter().any(|f| f.node == *called && f.visibility > Visibility::Private && !f.decl.pure)
            }).map(|(_, span, name)| (*span, name.clone())).collect();
            for (span, name) in found {
                let message = format!("the compiler runs this, and `{name}` is `pub` but does not promise to stay pure");
                self.error_help(span, message, format!("mark `{name}` as `pure`"));
            }
        }
        self.spread(|e| &mut e.outside, "does something outside the program");
        self.spread(|e| &mut e.changes, "changes an entity");
        self.spread(|e| &mut e.reads, "reads an entity");
        let effects = &self.effects;
        self.asserts.retain(|(node, _)| effects[*node].outside.is_none() && effects[*node].changes.is_none());
        for (node, span) in std::mem::take(&mut self.must_read_own) {
            if let Some((_, why)) = &self.effects[node].reads {
                let message = format!("a rule of `data` reads only the value's own fields, but this {why}");
                self.error_help(span, message, "an entity can change later, and then the value would break its rule");
            }
        }
        for (node, span, what) in std::mem::take(&mut self.must_be_pure) {
            let effects = &self.effects[node];
            if let Some((_, why)) = effects.outside.as_ref().or(effects.changes.as_ref()) {
                let message = format!("{what} must be pure, but it {why}");
                self.error(span, message);
            }
        }
        for (node, span, what) in std::mem::take(&mut self.must_be_undoable) {
            if let Some((_, why)) = &self.effects[node].outside {
                let message = format!("{what} {why}, which cannot be undone");
                self.error_help(span, message, "do it in a `func`, and pass the action what it needs");
            }
        }
    }

    /// Follows calls from each function with an effect back to its callers.
    fn spread(&mut self, pick: fn(&mut Effects) -> &mut Option<(Span, String)>, what: &str) {
        loop {
            let has: Vec<bool> = self.effects.iter_mut().map(|e| pick(e).is_some()).collect();
            let mut spread = false;
            for (i, effects) in self.effects.iter_mut().enumerate() {
                if !has[i]
                    && let Some((_, span, name)) = effects.calls.iter().find(|(node, ..)| has[*node])
                {
                    let why = (*span, format!("calls `{name}`, which {what}"));
                    *pick(effects) = Some(why);
                    spread = true;
                }
            }
            if !spread {
                return;
            }
        }
    }

    fn impure(&mut self, span: Span, why: String) {
        self.effects[self.body.node].outside.get_or_insert((span, why));
    }
    fn changes(&mut self, span: Span, why: String) {
        self.effects[self.body.node].changes.get_or_insert((span, why));
    }

    // ------------------------------------------------------------ Names

    fn local(&self, name: &str) -> Option<usize> {
        self.body.locals.iter().rposition(|l| l.name == name)
    }

    fn declare(&mut self, name: &Name, ty: Ty, kind: Kind) {
        let count = self.errors.len();
        if name.text != "_" {
            let hides_member = self.body.this.clone().is_some_and(|this| {
                !matches!(self.member(&this, &name.text), Found::Nothing | Found::Library(..))
            });
            if self.local(&name.text).is_some() {
                self.error_help(name.span, format!("`{}` already exists here", name.text), "choose another name");
            } else if hides_member {
                self.error_help(name.span, format!("`{}` would hide a member with the same name", name.text), "choose another name");
            } else if self.names.functions.contains_key(&name.text) && !self.names.imported.contains(&name.text) {
                self.error_help(name.span, format!("`{}` would hide the function with the same name", name.text), "choose another name");
            }
        }
        self.body.present.remove(&name.text);
        let used = name.text.starts_with('_') || self.errors.len() > count;
        self.body.locals.push(Local { name: name.text.clone(), ty, kind, span: name.span, used, sent: None, assigned: false, carried: None, buffer: None });
    }

    fn close_scope(&mut self, size: usize) {
        for local in self.body.locals.split_off(size) {
            self.body.present.remove(&local.name);
            if let (Some(sent), true) = (local.sent, local.assigned) {
                let help = format!("copy it into a constant first, as in `var! copy = {}`", local.name);
                self.error_help(sent, format!("`{}` changes, so a parallel task cannot use it", local.name), help);
            }
            if let Some(private) = local.buffer {
                self.close_buffer(private);
            }
            if !local.used {
                let help = "remove it, or start its name with `_`";
                self.error_help(local.span, format!("`{}` is never used", local.name), help);
            }
        }
    }

    fn scoped<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let size = self.body.locals.len();
        let result = run(self);
        self.close_scope(size);
        result
    }

    /// Runs code that may not happen, so what it learns does not count afterwards.
    fn maybe<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let (left, present) = (self.body.left, self.body.present.clone());
        let result = run(self);
        self.body.left = left;
        // Something it assigned may be `none` now.
        self.body.present = present.intersection(&self.body.present).cloned().collect();
        result
    }

    /// Whether checks against `none` can be remembered for this name.
    fn is_stable(&self, name: &str) -> bool {
        match self.local(name) {
            Some(_) => !self.body.unstable.contains(name),
            None => match self.body.this.as_ref().map(|this| (self.entity_of(this), self.member(this, name))) {
                // Another task may change an entity's variables, but not its constants.
                Some((Some(entity), Found::Value { .. })) => entity.fields.iter().any(|f| f.name == name && f.constant),
                Some((None, Found::Value { .. })) => true,
                _ => self.names.constants.contains_key(name),
            },
        }
    }

    /// Names that hold a value when the condition is true, and when it is false.
    fn learn(&self, condition: &Expr) -> (HashSet<String>, HashSet<String>) {
        let none = || (HashSet::new(), HashSet::new());
        match &condition.kind {
            ExprKind::Unary { op: UnaryOp::Not, value } => {
                let (yes, no) = self.learn(value);
                (no, yes)
            }
            ExprKind::Binary { op: BinaryOp::And, left, right } => {
                let ((ay, an), (by, bn)) = (self.learn(left), self.learn(right));
                (&ay | &by, &an & &bn)
            }
            ExprKind::Binary { op: BinaryOp::Or, left, right } => {
                let ((ay, an), (by, bn)) = (self.learn(left), self.learn(right));
                (&ay & &by, &an | &bn)
            }
            ExprKind::Binary { op: op @ (BinaryOp::Equal | BinaryOp::NotEqual), left, right } => {
                let name = match (&left.kind, &right.kind) {
                    (ExprKind::Name(name), ExprKind::None) | (ExprKind::None, ExprKind::Name(name)) => name,
                    _ => return none(),
                };
                if !self.is_stable(name) {
                    return none();
                }
                let known = HashSet::from([name.clone()]);
                if *op == BinaryOp::NotEqual { (known, HashSet::new()) } else { (HashSet::new(), known) }
            }
            _ => none(),
        }
    }

    // ------------------------------------------------------------ Statements

    fn block(&mut self, block: &Block) {
        self.scoped(|c| {
            for stmt in &block.stmts {
                c.stmt(stmt);
            }
        });
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Declare { ty, constant, names, value } => self.declaration(ty, *constant, names, value),
            StmtKind::Use { name, value, close } => self.use_resource(name, value, close),
            StmtKind::Assign { place, op, value } => self.assign(place, *op, value),
            StmtKind::For { variable, pattern, items, body } => self.for_loop(*variable, pattern, items, body),
            StmtKind::ParallelFor { items, at_once, work } => self.parallel_loop(items, at_once.as_ref(), work, stmt.span),
            StmtKind::While { name, condition, body } => {
                self.forget_assigned(body);
                let ty = self.condition(name, condition);
                let (yes, no) = self.learn(condition);
                self.body.loops.push(false);
                self.maybe(|c| {
                    c.body.present.extend(yes);
                    c.with_present(name, ty, |c| c.block(body));
                });
                let has_break = self.body.loops.pop() == Some(true);
                if !has_break {
                    self.body.present.extend(no);
                    self.body.left |= name.is_none() && matches!(condition.kind, ExprKind::Bool(true));
                }
            }
            StmtKind::Scope { name, body } => self.scope(name, body),
            StmtKind::Defer(body) => self.maybe(|c| match body {
                Body_::Block(block) => c.block(block),
                Body_::Expr(value) => {
                    c.expr(value, None);
                }
            }),
            StmtKind::Assert { value, fails: None } => {
                self.check(value, &Ty::Bool);
                let (yes, _) = self.learn(value);
                self.body.present.extend(yes);
            }
            StmtKind::Assert { value, fails: Some(wanted) } => {
                let wanted_type = self.resolve(wanted);
                let (_, sink) = self.collect(|c| c.expr(value, None));
                if !sink.unknown && !sink.fails.contains(&wanted_type) && wanted_type != Ty::Unknown {
                    let message = format!("this never fails with `{}`", self.show(&wanted_type));
                    self.error(wanted.span, message);
                }
            }
            StmtKind::Widget { widget, .. } => {
                self.error_help(widget.span, "widgets cannot be here", "put them directly in a view, not in a function inside it");
            }
            StmtKind::Expr(expr) => self.expr_stmt(expr),
        }
    }

    /// `use name = value`, which calls `name.close()` at the end of the block.
    fn use_resource(&mut self, name: &Name, value: &Expr, close: &Body_) {
        let ty = self.expr(value, None);
        self.declare(name, ty.clone(), Kind::Constant);
        self.body.locals.last_mut().expect("just declared").used = true;
        let Body_::Expr(close) = close else { return };
        if ty.is_unknown() || ty == Ty::Never {
            return;
        }
        let shown = self.show(&ty);
        if ty.is_optional() {
            return self.error_help(value.span, format!("`use` cannot close `{shown}`, because it may be `none`"), "check it first, as in `use f = found ?? return`");
        }
        if !matches!(self.member(&ty, "close"), Found::Function(..) | Found::TraitFunction(..) | Found::Library(..)) {
            return self.error_help(value.span, format!("`use` cannot close `{shown}`, because it has no function `close`"), "use `var!` instead");
        }
        let count = self.errors.len();
        let (_, sink) = self.collect(|c| c.expr(close, None));
        if self.errors.len() > count {
            self.errors.truncate(count);
            self.error_help(value.span, format!("`use` cannot close `{shown}`, because its `close` needs values"), "call it in a `defer`");
        } else if !sink.fails.is_empty() {
            let message = format!("`use` cannot close `{shown}`, because its `close` can fail with `{}`", self.show_all(&sink.fails));
            self.error_help(value.span, message, format!("write `defer {}.close() catch ...` after a `var!`", name.text));
        }
    }

    fn declaration(&mut self, ty: &Option<Type>, constant: bool, names: &[Name], value: &Option<Expr>) {
        let kind = if constant { Kind::Constant } else { Kind::Variable };
        if let Some(written) = ty {
            let ty = self.resolve(written);
            match value {
                Some(value) => self.check(value, &ty),
                None if !ty.has_default() => {
                    let message = format!("`{}` has no default, so `{}` needs a value", self.show(&ty), names[0].text);
                    self.error_help(names[0].span, message, "add `= ...`");
                }
                None => {}
            }
            return self.declare_carried(&names[0], ty, kind, value.as_ref());
        }
        let Some(value) = value else { return };
        let mut ty = self.expr(value, None);
        let problem = match ty {
            Ty::None => Some("`none` alone does not say what type this is"),
            Ty::Void => Some("this call returns nothing"),
            Ty::Never => Some("this never produces a value"),
            _ => None,
        };
        if let Some(problem) = problem {
            self.error_help(value.span, problem, format!("state the type, as in `Int? {} = none`", names[0].text));
            ty = Ty::Unknown;
        }
        if names.len() == 1 {
            return self.declare_carried(&names[0], ty, kind, Some(value));
        }
        let parts = match &ty {
            Ty::Tuple(parts) if parts.len() == names.len() => parts.clone(),
            Ty::Unknown => vec![Ty::Unknown; names.len()],
            _ => {
                let message = format!("this is `{}`, not {} values", self.show(&ty), names.len());
                self.error(value.span, message);
                vec![Ty::Unknown; names.len()]
            }
        };
        for (name, ty) in names.iter().zip(parts) {
            self.declare(name, ty, kind);
        }
    }

    fn forget_assigned(&mut self, body: &Block) {
        let mut names = HashSet::new();
        assigned_in_block(body, true, true, &mut names);
        self.body.present.retain(|n| !names.contains(n));
    }

    fn for_loop(&mut self, variable: bool, pattern: &Pattern, items: &Expr, body: &Block) {
        let ty = self.keep_private(items, |c| c.looped(items));
        let element = match &ty {
            Ty::List(element) => (**element).clone(),
            Ty::Receiver(element) => {
                self.impure(items.span, "waits for another task".into());
                if variable {
                    self.error_help(pattern.span, "what comes out of a channel cannot be changed there", "remove the `var`");
                }
                (**element).clone()
            }
            Ty::Pipeline(element, _) => {
                self.impure(items.span, "runs a pipeline".into());
                if variable {
                    self.error_help(pattern.span, "what comes out of a pipeline cannot be changed there", "remove the `var`");
                }
                (**element).clone()
            }
            Ty::Buffer(element) => {
                self.uses_buffer(items, items.span);
                if variable {
                    self.error_help(pattern.span, "the elements of a buffer cannot be changed this way", "remove the `var`, and assign `buffer[i]`");
                }
                (**element).clone()
            }
            Ty::Set(element) => {
                if variable {
                    self.error_help(pattern.span, "the elements of a set cannot be changed in place", "remove the `var`, and build a new set");
                }
                (**element).clone()
            }
            ty if !matches!(ty, Ty::Set(_)) && collected(ty).is_some() => {
                if variable {
                    self.error_help(pattern.span, format!("the elements of `{}` cannot be changed in place", self.show(ty)), "remove the `var`, and build a new one");
                }
                collected(ty).unwrap_or(Ty::Unknown)
            }
            Ty::Range => {
                if variable {
                    self.error_help(pattern.span, "the numbers of a range cannot be changed", "remove the `var`");
                }
                Ty::Int
            }
            Ty::Unknown | Ty::Never => Ty::Unknown,
            ty if let Some(iterated) = self.iterated(ty) => {
                self.goes_over(items, ty, items.span);
                if variable {
                    self.error_help(pattern.span, "what comes out of an `Iterate` cannot be changed there", "remove the `var`");
                }
                iterated.element
            }
            _ => {
                let diag = Diag::new(items.span, format!("`{}` cannot be looped over", self.show(&ty)));
                self.errors.push(match &ty {
                    Ty::Generic(GRID, _) => diag.help("use `.to_list()`, or the number of `.rows` and `.columns`"),
                    _ if literal_parts(&ty).is_some() => diag.help("use `.entries()`, `.keys()` or `.values()`"),
                    Ty::Optional(_) => diag.help("it may be `none`; add `?? []`"),
                    _ => diag.help("a list is needed"),
                });
                Ty::Unknown
            }
        };
        let in_view = self.body.in_view;
        if variable && self.iterated(&ty).is_none() && collected(&ty).is_none() && !matches!(ty, Ty::Unknown | Ty::Receiver(_) | Ty::Pipeline(..) | Ty::Set(_) | Ty::Buffer(_) | Ty::Range) {
            if in_view { self.bound_place(items) } else { self.place(items) };
        }
        self.forget_assigned(body);
        self.body.loops.push(false);
        self.maybe(|c| {
            c.scoped(|c| {
                let kind = match variable {
                    true if in_view => Kind::Bound,
                    true => Kind::Variable,
                    false => Kind::LoopName,
                };
                let size = c.body.locals.len();
                let pat = c.pattern(pattern, &element, kind);
                if variable {
                    // Assigning to it changes the list, so that counts as using it.
                    c.body.locals[size..].iter_mut().for_each(|l| l.used = true);
                }
                if let Some(missing) = uncovered(c, &[vec![pat]], &[Pat::Any], &[element]) {
                    c.error(pattern.span, format!("this does not cover `{}`", missing[0]));
                }
                if in_view { c.view_block(body) } else { c.block(body) }
            });
        });
        self.body.loops.pop();
    }

    fn assign(&mut self, place: &Expr, op: AssignOp, value: &Expr) {
        if let ExprKind::Name(name) = &place.kind {
            if name == "_" {
                self.expr(value, None);
                return;
            }
            let known = self.local(name).is_some()
                || self.names.constants.contains_key(name)
                || self.body.this.clone().is_some_and(|t| !matches!(self.member(&t, name), Found::Nothing));
            if !known {
                self.expr(value, None);
                let help = format!("declare it with `var {name} = ...`, or `var! {name} = ...` for a constant");
                return self.error_help(place.span, format!("there is no variable named `{name}`"), help);
            }
        }
        let Some(ty) = self.place(place) else {
            // The target is already reported, so do not complain about what the value should be.
            self.expr(value, Some(&Ty::Unknown));
            return;
        };
        let new = if op == AssignOp::Set {
            self.check_type(value, &ty)
        } else {
            let op = match op {
                AssignOp::Add => BinaryOp::Add,
                AssignOp::Sub => BinaryOp::Sub,
                AssignOp::Mul => BinaryOp::Mul,
                _ => BinaryOp::Div,
            };
            let current = match &place.kind {
                ExprKind::Name(name) if self.body.present.contains(name) => ty.present().clone(),
                ExprKind::Index { object, .. } if map_parts(&self.keep_private(object, |c| c.silent(object))).is_some() => ty.clone().optional(),
                _ => ty.clone(),
            };
            let by = self.operand(op, &current);
            let right = self.number_beside(value, by.as_ref().unwrap_or(current.present()));
            self.arithmetic(op, &current, &right, place.span, value.span)
        };
        if let ExprKind::Name(name) = &place.kind {
            if new.is_optional() || !ty.is_optional() || !self.is_stable(name) {
                self.body.present.remove(name);
            } else {
                self.body.present.insert(name.clone());
            }
        }
    }

    /// Checks that an entity's own code may assign a field here, and returns the field's type.
    fn own_field(&mut self, ty: &Ty, name: &str, span: Span) -> Option<Ty> {
        let id = ty.id()?;
        let type_name = self.types[id].name.clone();
        let entity = self.entity(id)?;
        let Some(field) = entity.fields.iter().find(|f| f.name == name).cloned() else {
            if entity.tables.iter().any(|(n, _)| n == name) {
                self.error_help(span, format!("`{name}` is a table"), "change it with `add` and `remove`");
            } else if name == "id" || matches!(self.member(ty, name), Found::Value { .. }) {
                self.error(span, format!("`{name}` can only be read"));
            } else {
                let name = Name { text: name.into(), span };
                self.no_member(ty, &name);
            }
            return None;
        };
        let needs_action = entity.needs_action(ty);
        if self.body.this.as_ref() != Some(ty) {
            let help = format!("add an action or a function to `{type_name}` that does it");
            self.error_help(span, format!("only `{type_name}` can change its `{name}`"), help);
        } else if field.constant {
            self.error_help(span, format!("`{name}` is a constant"), "remove the `!` where it is declared");
        } else if needs_action && self.body.binding {
            let message = format!("`{name}` can only change in an action, so a widget cannot be bound to it");
            self.error_help(span, message, "bind a field of the window's entity, and pass it to an action");
        } else if needs_action && !self.body.in_action {
            let message = format!("`{name}` can only change in an action");
            self.error_help(span, message, format!("`{type_name}` {}", self.why_action(id)));
        } else {
            self.changes(span, format!("changes `{name}`"));
            return Some(field.ty.fill(&self.types[id].known(ty.args())));
        }
        None
    }

    fn why_action(&self, id: usize) -> &'static str {
        match self.entity(id) {
            Some(e) if e.is_store => "is a store, so make this an action, and keep it out of closures",
            Some(e) if e.has_rules => "has rules, so make this an action, and keep it out of closures",
            _ => "is kept in a table, so make this an action, and keep it out of closures",
        }
    }

    /// Checks that something can be assigned, and returns its type.
    fn place(&mut self, place: &Expr) -> Option<Ty> {
        if let ExprKind::Name(name) = &place.kind
            && self.local(name).is_none()
            && let Some(this) = self.body.this.clone()
            && self.entity_of(&this).is_some()
            && !matches!(self.member(&this, name), Found::Nothing)
        {
            self.uses_self(place.span);
            return self.own_field(&this, name, place.span);
        }
        if let ExprKind::Member { object, name, .. } = &place.kind
            && let ty = self.silent(object)
            && self.entity_of(&ty).is_some()
        {
            self.expr(object, None);
            return self.own_field(&ty, &name.text, name.span);
        }
        match &place.kind {
            ExprKind::Name(name) => {
                let Some(index) = self.local(name) else {
                    let what = if self.names.constants.contains_key(name) { "a constant" } else { "part of a value that never changes" };
                    let help = if self.body.this.is_some() { "return a changed copy with `self with { ... }`" } else { "use a variable" };
                    self.error_help(place.span, format!("`{name}` is {what}"), help);
                    return None;
                };
                let local = &self.body.locals[index];
                let (kind, ty, ty_name) = (local.kind, local.ty.clone(), self.show(&local.ty));
                match kind {
                    Kind::Variable => {
                        self.share_buffer(index);
                        self.changes_local(index, place.span);
                        return Some(ty);
                    }
                    Kind::Bound if self.body.binding => return Some(ty),
                    Kind::Bound => {
                        let help = "change the list itself, in a function of the entity";
                        self.error_help(place.span, format!("only a `bind:` can change `{name}`"), help);
                    }
                    Kind::Constant => {
                        let help = "remove the `!` where it is declared";
                        self.error_help(place.span, format!("`{name}` is a constant"), help);
                    }
                    Kind::Parameter => {
                        let help = format!("copy it into a variable, as in `{ty_name} current = {name}`");
                        self.error_help(place.span, format!("`{name}` is a parameter, and those are constant"), help);
                    }
                    Kind::LoopName => {
                        let help = format!("write `for var {name}` to change the list's elements");
                        self.error_help(place.span, format!("`{name}` is constant in this loop"), help);
                    }
                }
                None
            }
            ExprKind::Member { object, name, .. } => {
                let ty = self.place(object)?;
                if ty.id().is_some_and(|id| self.data_rules.contains_key(&id)) {
                    let help = format!("make a changed copy, as in `try value with {{ {}: ... }}`", name.text);
                    self.error_help(place.span, format!("`{}` has rules, so its fields cannot be assigned", self.show(&ty)), help);
                    return None;
                }
                match self.member(&ty, &name.text) {
                    _ if ty == Ty::Unknown => Some(Ty::Unknown),
                    Found::Value { ty, computed: false } => Some(ty),
                    Found::Value { .. } => {
                        self.error(place.span, format!("`{}` is computed, so it cannot be assigned", name.text));
                        None
                    }
                    _ => {
                        self.no_member(&ty, name);
                        None
                    }
                }
            }
            // The buffer changes, and not what holds it.
            ExprKind::Index { object, index } if matches!(self.peek(object), Ty::Buffer(_)) => {
                let (ty, _) = self.receiver(object, false);
                let Ty::Buffer(element) = ty else { return None };
                self.uses_buffer(object, place.span);
                self.separate(|c| c.check(index, &Ty::Int));
                Some(*element)
            }
            ExprKind::Index { object, index } if matches!(index.kind, ExprKind::Range { .. }) => {
                self.place(object)?;
                self.error_help(place.span, "a part of a list cannot be assigned", "assign one element, or build a new list with `+`");
                None
            }
            ExprKind::Index { object, index } => match self.place(object)? {
                ty if let Some((key, value)) = map_parts(&ty) => {
                    self.check(index, &key);
                    Some(value)
                }
                Ty::List(element) => {
                    self.check(index, &Ty::Int);
                    Some(*element)
                }
                Ty::Unknown => {
                    self.expr(index, None);
                    Some(Ty::Unknown)
                }
                other => {
                    let message = format!("`{}` has no elements to assign", self.show(&other));
                    self.error(place.span, message);
                    None
                }
            },
            _ => {
                self.error(place.span, "only a variable, a field or an element can be assigned");
                None
            }
        }
    }

    /// The type of something already checked, without reporting its mistakes twice.
    fn silent(&mut self, expr: &Expr) -> Ty {
        let count = self.errors.len();
        let ty = self.expr(expr, None);
        self.errors.truncate(count);
        ty
    }

    fn expr_stmt(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::If { name, condition, then, otherwise } => {
                self.branches(name, condition, |c| c.block(then), |c| {
                    if let Some(otherwise) = otherwise {
                        c.expr_stmt(otherwise);
                    }
                });
            }
            ExprKind::Match { value, arms } => {
                self.match_arms(value, arms, expr.span, |c, body| {
                    c.expr_stmt(body);
                    Ty::Void
                });
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Return(_) | ExprKind::Fail(_) | ExprKind::Break | ExprKind::Continue => {
                self.expr(expr, None);
                self.body.left = true;
            }
            _ => {
                let count = self.errors.len();
                let ty = self.expr(expr, None);
                let mut inner = expr;
                while let ExprKind::Try(value) = &inner.kind {
                    inner = value;
                }
                if self.body.last_action == Some(inner.span) || matches!(ty, Ty::Task(..)) {
                    return;
                }
                let reported = self.errors[count..].iter().any(|e| e.span == expr.span);
                if !reported && !matches!(ty, Ty::Void | Ty::Never | Ty::Unknown) {
                    let message = format!("this `{}` is not used", self.show(&ty));
                    self.error_help(expr.span, message, "use it, or discard it with `_ = ...`");
                }
            }
        }
    }

    /// Checks what follows `if` or `while`. The result is the type of the constant that it makes, if it has a name.
    fn condition(&mut self, name: &Option<Name>, value: &Expr) -> Ty {
        let Some(name) = name else {
            self.check(value, &Ty::Bool);
            return Ty::Bool;
        };
        match self.expr(value, None) {
            Ty::Optional(inner) => *inner,
            Ty::Unknown => Ty::Unknown,
            Ty::None => {
                self.error(value.span, "this is always `none`");
                Ty::Unknown
            }
            Ty::Void => {
                self.error(value.span, "this call returns nothing");
                Ty::Unknown
            }
            Ty::Never => {
                self.error(value.span, "this never produces a value");
                Ty::Unknown
            }
            ty => {
                let message = format!("this `{}` is never `none`", self.show(&ty));
                self.error_help(value.span, message, format!("write `var! {} = ...` on a line of its own", name.text));
                ty
            }
        }
    }

    /// Checks code that has the constant of an `if var!` or `while var!`.
    fn with_present<T>(&mut self, name: &Option<Name>, ty: Ty, run: impl FnOnce(&mut Self) -> T) -> T {
        self.scoped(|c| {
            if let Some(name) = name {
                c.declare(name, ty, Kind::Constant);
            }
            run(c)
        })
    }

    /// Checks both sides of a condition, and keeps what is true after either.
    fn branches<T>(&mut self, name: &Option<Name>, condition: &Expr, yes: impl FnOnce(&mut Self) -> T, no: impl FnOnce(&mut Self) -> T) -> (T, T) {
        let ty = self.condition(name, condition);
        let (when_true, when_false) = self.learn(condition);
        let (left, present) = (self.body.left, self.body.present.clone());
        self.body.left = false;
        self.body.present.extend(when_true);
        let first = self.with_present(name, ty, yes);
        let (first_left, first_present) = (self.body.left, std::mem::replace(&mut self.body.present, present));
        self.body.left = false;
        self.body.present.extend(when_false);
        let second = no(self);
        let second_left = self.body.left;
        if second_left {
            self.body.present = first_present;
        } else if !first_left {
            self.body.present = &self.body.present & &first_present;
        }
        self.body.left = left || (first_left && second_left);
        (first, second)
    }

    // ------------------------------------------------------------ Matching

    fn match_arms(&mut self, value: &Expr, arms: &[Arm], span: Span, mut run: impl FnMut(&mut Self, &Expr) -> Ty) -> Vec<(Ty, Span)> {
        let ty = self.expr(value, None);
        let (left, before) = (self.body.left, self.body.present.clone());
        let mut rows: Vec<Vec<Pat>> = Vec::new();
        let mut results = Vec::new();
        let mut after: Option<HashSet<String>> = None;
        for arm in arms {
            self.body.left = false;
            self.body.present = before.clone();
            // Once `none` is covered, a plain name holds a value.
            let none_covered = ty.is_optional()
                && rows.iter().any(|r| matches!(r[0], Pat::Any | Pat::Shape(Shape::None, _)));
            let seen = if none_covered { ty.present().clone() } else { ty.clone() };
            let size = self.body.locals.len();
            let mut pat = self.pattern(&arm.pattern, &seen, Kind::Constant);
            if none_covered && !matches!(pat, Pat::Any) {
                pat = Pat::Shape(Shape::Present, vec![pat]);
            }
            if !ty.is_unknown() && uncovered(self, &rows, std::slice::from_ref(&pat), std::slice::from_ref(&ty)).is_none() {
                self.error(arm.pattern.span, "earlier cases already cover this one");
            }
            if let Some(guard) = &arm.guard {
                self.check(guard, &Ty::Bool);
                let (yes, _) = self.learn(guard);
                self.body.present.extend(yes);
            } else {
                rows.push(vec![pat]);
            }
            let result = run(self, &arm.body);
            results.push((result, arm.body.span));
            self.close_scope(size);
            if !self.body.left {
                let present = std::mem::take(&mut self.body.present);
                after = Some(after.map_or(present.clone(), |a| &a & &present));
            }
        }
        if !ty.is_unknown()
            && let Some(missing) = uncovered(self, &rows, &[Pat::Any], &[ty])
        {
            let start = Span::new(span.start, span.start + "match".len());
            self.error_help(start, format!("this does not cover `{}`", missing[0]), "add a case for it, or `_` for everything else");
        }
        self.body.left = left || after.is_none();
        self.body.present = after.unwrap_or(before);
        results
    }

    fn pattern(&mut self, pattern: &Pattern, ty: &Ty, kind: Kind) -> Pat {
        // Anything but a name or `_` looks inside an optional.
        if let Ty::Optional(inner) = ty {
            match &pattern.kind {
                PatternKind::Any | PatternKind::Name(_) => {}
                PatternKind::Literal(value) if value.kind == ExprKind::None => return Pat::Shape(Shape::None, vec![]),
                _ => return Pat::Shape(Shape::Present, vec![self.pattern(pattern, inner, kind)]),
            }
        }
        match &pattern.kind {
            PatternKind::Any => Pat::Any,
            PatternKind::Name(name) => {
                self.declare(&Name { text: name.clone(), span: pattern.span }, ty.clone(), kind);
                Pat::Any
            }
            PatternKind::Tuple(parts) => {
                let types = match ty {
                    Ty::Tuple(types) if types.len() == parts.len() => types.clone(),
                    _ => {
                        if *ty != Ty::Unknown {
                            let message = format!("this is `{}`, not {} values", self.show(ty), parts.len());
                            self.error(pattern.span, message);
                        }
                        vec![Ty::Unknown; parts.len()]
                    }
                };
                // With the wrong number of names, covering every case means nothing.
                let fits = matches!(ty, Ty::Tuple(types) if types.len() == parts.len());
                let parts = parts.iter().zip(&types).map(|(p, t)| self.pattern(p, t, kind)).collect();
                if fits { Pat::Shape(Shape::Tuple, parts) } else { Pat::Any }
            }
            PatternKind::Literal(value) => {
                self.check(value, ty);
                match &value.kind {
                    ExprKind::Bool(b) if *ty == Ty::Bool => Pat::Shape(Shape::Bool(*b), vec![]),
                    ExprKind::Bool(_) | ExprKind::None => Pat::Any,
                    other => Pat::Shape(Shape::Literal(literal_text(other)), vec![]),
                }
            }
            PatternKind::Range { start, end, inclusive } => {
                self.check(start, ty);
                self.check(end, ty);
                let (first, last) = (literal_text(&start.kind), literal_text(&end.kind));
                let order = match (first.parse::<i128>(), last.parse::<i128>()) {
                    (Ok(first), Ok(last)) => first.partial_cmp(&last),
                    _ => first.parse::<f64>().ok().partial_cmp(&last.parse::<f64>().ok()),
                };
                if order.is_some_and(|o| o.is_gt() || (o.is_eq() && !inclusive)) {
                    self.error_help(pattern.span, "this range is empty, so nothing ever matches it", "write the smaller number first");
                }
                Pat::Shape(Shape::Literal(format!("{first}{}{last}", if *inclusive { "..=" } else { "..<" })), vec![])
            }
            PatternKind::Data { ty: written, fields } => {
                let wanted = self.pattern_type(written, ty);
                let types = self.data_fields(&wanted);
                let case = match ty {
                    Ty::Errors(all) => all.iter().position(|t| *t == wanted),
                    _ => None,
                };
                let fits = case.is_some() || *ty == wanted;
                if wanted == Ty::Unknown || ty.is_unknown() {
                    // Reported already.
                } else if types.is_none() {
                    let message = format!("`{}` cannot be opened, because it is not `data`", self.show(&wanted));
                    self.error_help(written.span, message, format!("write `{} name` and use the name", self.show(&wanted)));
                } else if !fits {
                    let message = format!("this is `{}`, not `{}`", self.show(ty), self.show(&wanted));
                    self.error(written.span, message);
                }
                if kind == Kind::Variable && wanted.id().is_some_and(|id| self.data_rules.contains_key(&id)) {
                    let message = format!("`{}` has rules, so `for var` cannot change its fields", self.show(&wanted));
                    self.error_help(pattern.span, message, "give the whole value a name, and assign a new one");
                }
                let name = self.show(&wanted);
                let parts = self.field_patterns(&name, types.as_deref(), fields, pattern.span, kind);
                if !fits || types.is_none() {
                    return wrong_pattern();
                }
                let opened = Pat::Shape(Shape::Tuple, parts);
                case.map_or(opened.clone(), |i| Pat::Shape(Shape::Case(i), vec![opened]))
            }
            PatternKind::List { before, rest, after } => {
                let element = match ty {
                    Ty::List(element) => (**element).clone(),
                    _ => {
                        if !ty.is_unknown() {
                            self.error(pattern.span, format!("this is `{}`, not a list", self.show(ty)));
                        }
                        Ty::Unknown
                    }
                };
                let before = before.iter().map(|p| self.pattern(p, &element, kind)).collect();
                if let Some(Rest { name: Some(name), .. }) = rest {
                    if matches!(kind, Kind::Variable | Kind::Bound) {
                        self.error_help(name.span, "the remaining elements cannot be changed in place", "remove the `var`");
                    }
                    self.declare(name, Ty::List(Box::new(element.clone())), kind);
                }
                let after = after.iter().map(|p| self.pattern(p, &element, kind)).collect();
                if matches!(ty, Ty::List(_)) { Pat::List { before, after, open: rest.is_some() } } else { wrong_pattern() }
            }
            PatternKind::Typed { ty: written, name } => {
                let wanted = self.pattern_type(written, ty);
                self.declare(name, wanted.clone(), kind);
                match ty {
                    Ty::Errors(all) => match all.iter().position(|t| *t == wanted) {
                        Some(i) => return Pat::Shape(Shape::Case(i), vec![Pat::Any]),
                        None => {
                            let message = format!("this is never `{}`; it is `{}`", self.show(&wanted), self.show(ty));
                            self.error(written.span, message);
                        }
                    },
                    _ if *ty == wanted || ty.is_unknown() || wanted.is_unknown() => {}
                    _ => {
                        let message = format!("this is `{}`, not `{}`", self.show(ty), self.show(&wanted));
                        self.error(written.span, message);
                    }
                }
                Pat::Any
            }
            PatternKind::Variant { ty: written, name, fields } => {
                if let Some(written) = written {
                    let stated = self.pattern_type(written, ty);
                    if !self.fits(&stated, ty) {
                        let message = format!("this is `{}`, not `{}`", self.show(ty), self.show(&stated));
                        self.error(written.span, message);
                    }
                }
                let Some((index, types)) = self.variant(ty, name) else {
                    for field in fields {
                        self.pattern(field, &Ty::Unknown, kind);
                    }
                    return Pat::Any;
                };
                let parts = self.field_patterns(&format!(".{}", name.text), Some(&types), fields, pattern.span, kind);
                Pat::Shape(Shape::Case(index), parts)
            }
        }
    }

    /// The type in a pattern. What its type parameters stand for can be left out, because the value's type says it.
    fn pattern_type(&mut self, written: &Type, ty: &Ty) -> Ty {
        let all = if let Ty::Errors(all) = ty { &all[..] } else { std::slice::from_ref(ty) };
        let mut wanted = None;
        if let TypeKind::Named { path, args } = &written.kind {
            let name = path.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(".");
            if let (Some(Some(id)), true) = (self.names.types.get(&name), args.is_empty()) {
                wanted = all.iter().find(|t| matches!(t, Ty::Generic(i, _) if i == id)).cloned();
            }
            if args.is_empty() {
                wanted = wanted.or_else(|| all.iter().find(|t| self.older_type(&name, &[], Some(t)).is_some()).cloned());
            }
        }
        let wanted = match wanted {
            Some(wanted) => {
                self.notes.insert(written.span, wanted.clone());
                wanted
            }
            None => self.resolve(written),
        };
        if let Some(twin) = all.iter().find(|t| matches!(t, Ty::Generic(..)) && t.id() == wanted.id() && **t != wanted) {
            let message = format!("a running program cannot tell `{}` and `{}` apart", self.show(&wanted), self.show(twin));
            if all.contains(&wanted) {
                self.error_help(written.span, message, "use two different types for these errors");
            }
        }
        wanted
    }

    /// Checks the patterns for the fields of `data` or a variant. `types` is `None` if the fields are not known.
    fn field_patterns(&mut self, name: &str, types: Option<&[ParamInfo]>, fields: &[Pattern], span: Span, kind: Kind) -> Vec<Pat> {
        if let Some(types) = types
            && types.len() != fields.len()
        {
            let message = format!("`{name}` has {}, but this lists {}", count(types.len(), "field"), fields.len());
            self.error_help(span, message, "use `_` for a field you do not need");
        }
        let types = types.unwrap_or(&[]);
        let mut parts: Vec<Pat> = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let ty = types.get(i).map_or(Ty::Unknown, |p| p.ty.clone());
            parts.push(self.pattern(field, &ty, kind));
        }
        parts.resize_with(types.len(), || Pat::Any);
        parts
    }

    /// Finds a variant of an enum, or explains why there is none.
    fn variant(&mut self, ty: &Ty, name: &Name) -> Option<(usize, Vec<ParamInfo>)> {
        if ty.is_unknown() {
            return None;
        }
        if let Some(id) = ty.present().id()
            && let TypeKindInfo::Enum(all) = &self.types[id].kind
        {
            if let Some(i) = all.iter().position(|(n, _)| *n == name.text) {
                return Some((i, self.types[id].filled(&all[i].1, ty.present().args()).into_owned()));
            }
            let names: Vec<String> = all.iter().map(|(n, _)| n.clone()).collect();
            let diag = Diag::new(name.span, format!("`{}` has no variant `{}`", self.types[id].name, name.text));
            self.errors.push(suggest(diag, &name.text, names.iter().map(String::as_str)));
            return None;
        }
        let message = format!("`{}` is not an enum, so it has no variant `{}`", self.show(ty), name.text);
        self.error(name.span, message);
        None
    }

    // ------------------------------------------------------------ Expressions

    /// Checks that an expression has the expected type.
    fn check(&mut self, expr: &Expr, expected: &Ty) {
        self.check_type(expr, expected);
    }

    /// As `check`, and returns the type the expression has by itself.
    fn check_type(&mut self, expr: &Expr, expected: &Ty) -> Ty {
        let ty = self.expr(expr, Some(expected));
        // Branches were already checked one by one.
        let branches = matches!(expr.kind, ExprKind::If { .. } | ExprKind::Match { .. });
        if !branches && !self.fits(&ty, expected) {
            self.mismatch(&ty, expected, expr.span);
        }
        ty
    }

    fn mismatch(&mut self, found: &Ty, expected: &Ty, span: Span) {
        let diag = if *found == Ty::Void {
            Diag::new(span, format!("expected `{}`, but this returns nothing", self.show(expected)))
        } else {
            Diag::new(span, format!("expected `{}`, found `{}`", self.show(expected), self.show(found)))
        };
        if let (Ty::Func { pure: false, sendable, params, result, fails }, Ty::Func { pure: true, .. }) = (found, expected.present())
            && self.fits(&Ty::Func { pure: true, sendable: *sendable, params: params.clone(), result: result.clone(), fails: fails.clone() }, expected)
        {
            let help = "state its type where it is declared, as in `pure (Int) => Int`, or write the function here";
            return self.error_help(span, "this function may do anything, and one that is `pure` is expected", help);
        }
        if let (Ty::Func { sendable: false, .. }, Ty::Func { sendable: true, .. }) = (found, expected.present())
            && let Some(why) = self.stuck.get(&span)
        {
            let message = format!("this function cannot go to a parallel task, because {why}");
            self.errors.push(Diag::new(span, message).help(format!("`{}` is expected here", self.show(expected))));
            return;
        }
        self.errors.push(match (found, expected) {
            (Ty::Optional(inner), _) if self.fits(inner, expected) => {
                diag.help("it may be `none`; add `?? ...` or check it first")
            }
            (Ty::None, _) => diag.help(format!("only `{}?` can be `none`", self.show(expected))),
            (Ty::Int, Ty::Float) => diag.help("convert it with `.to_float()`"),
            (Ty::Int | Ty::Sized(_), Ty::Decimal) => diag.help("convert it with `.to_decimal()`"),
            (_, Ty::Str) if !matches!(found, Ty::Void | Ty::Func { .. }) => diag.help("put it in a string, as in `\"{value}\"`"),
            (_, Ty::Bool) => diag.help("compare it with something, as in `x > 0`"),
            (Ty::Func { result, .. }, _) if self.fits(result, expected) => diag.help("add `()` to call it"),
            _ => diag,
        });
    }

    /// The type of one branch of an `if` or `match` used as a value.
    fn branch(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        match (&expr.kind, expected) {
            (ExprKind::Block(block), _) => self.value_block(block, expected),
            (ExprKind::Return(_) | ExprKind::Fail(_) | ExprKind::Break | ExprKind::Continue, _) => {
                self.expr(expr, None);
                self.body.left = true;
                Ty::Never
            }
            (_, Some(ty)) => {
                self.check(expr, ty);
                ty.clone()
            }
            _ => self.expr(expr, None),
        }
    }

    fn value_block(&mut self, block: &Block, expected: Option<&Ty>) -> Ty {
        self.scoped(|c| {
            let Some((last, before)) = block.stmts.split_last() else {
                c.error_help(block.span, "this block has no value", "end it with an expression");
                return Ty::Unknown;
            };
            for stmt in before {
                c.stmt(stmt);
            }
            if let StmtKind::Expr(value) = &last.kind {
                return c.branch(value, expected);
            }
            c.stmt(last);
            if c.body.left {
                return Ty::Never;
            }
            c.error_help(last.span, "this block has no value", "end it with an expression");
            Ty::Unknown
        })
    }

    fn merge(&mut self, results: Vec<(Ty, Span)>, expected: Option<&Ty>) -> Ty {
        if let Some(expected) = expected {
            return if results.iter().all(|(t, _)| *t == Ty::Never) { Ty::Never } else { expected.clone() };
        }
        let mut all = Ty::Never;
        for (ty, span) in results {
            match self.join(&all, &ty) {
                Some(joined) => all = joined,
                None => {
                    let message = format!("this is `{}`, but earlier branches give `{}`", self.show(&ty), self.show(&all));
                    self.error(span, message);
                }
            }
        }
        all
    }

    /// Runs code and gathers the errors its calls can fail with.
    fn collect<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> (T, Sink) {
        let outer = self.body.sink.replace(Sink::default());
        let result = run(self);
        let sink = std::mem::replace(&mut self.body.sink, outer).unwrap_or_default();
        (result, sink)
    }

    /// Runs code whose failing calls need their own `try`.
    fn separate<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.body.sink.take();
        let result = run(self);
        self.body.sink = outer;
        result
    }

    /// Records that a call can fail.
    /// `Unknown` in the list means that it is unclear whether the call can fail.
    fn raise(&mut self, fails: &[Ty], span: Span) {
        if let Some(sink) = &mut self.body.sink {
            for fail in fails {
                if *fail == Ty::Unknown {
                    sink.unknown = true;
                } else if !sink.fails.contains(fail) {
                    sink.fails.push(fail.clone());
                }
            }
        } else if fails.iter().any(|f| *f != Ty::Unknown) {
            let message = format!("this can fail with `{}`", self.show_all(fails));
            self.error_help(span, message, "write `try` to pass the error on, or handle it with `catch`");
        }
    }

    /// Records that errors leave the current function.
    fn leave_with(&mut self, fails: Vec<Ty>, span: Span) {
        for fail in fails {
            if let Ty::Errors(all) = fail {
                self.leave_with(all, span);
                continue;
            }
            if let Some(allowed) = &self.body.exits.allowed {
                if !allowed.contains(&fail) && fail != Ty::Unknown {
                    let help = if allowed.is_empty() {
                        format!("add `fails {}` to the signature, or handle it with `catch`", self.show(&fail))
                    } else {
                        format!("add `| {}` to its `fails`, or handle it with `catch`", self.show(&fail))
                    };
                    let message = format!("`{}` cannot leave this code", self.show(&fail));
                    self.error_help(span, message, help);
                }
            } else if !self.body.exits.fails.contains(&fail) {
                self.body.exits.fails.push(fail);
            }
        }
    }

    /// Works out the type of an expression. `expected` guides literals; it is not enforced here.
    fn expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let ty = self.expr_inner(expr, expected);
        let ty = self.as_sendable(expr, ty, expected);
        if matches!(expr.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Variant(_) | ExprKind::List(_) | ExprKind::Map(_) | ExprKind::Unary { op: UnaryOp::Negate, .. }) {
            self.notes.insert(expr.span, ty.clone());
        }
        self.note_static(expr.span, &ty);
        ty
    }

    /// Code can be checked more than once, and two expressions can have the same place. Then only what always holds counts.
    fn note_static(&mut self, span: Span, ty: &Ty) {
        // While not all is known yet, this says nothing.
        if ty.is_unknown() {
            return;
        }
        match self.statics.get_mut(&span) {
            Some(known) if known != ty => *known = Ty::Unknown,
            Some(_) => {}
            None => drop(self.statics.insert(span, ty.clone())),
        }
    }

    fn expr_inner(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(text) => self.whole_number(text, false, expected, span),
            ExprKind::Float(text) if expected.map(Ty::present) == Some(&Ty::Decimal) => {
                if Decimal::parse(text).is_none() {
                    self.error_help(span, "this number does not fit in `Decimal`", "it holds about 38 digits, with at most 28 decimals and no exponent");
                }
                Ty::Decimal
            }
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Char(_) => Ty::Char,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::None => Ty::None,
            ExprKind::Str(parts) => {
                for part in parts {
                    if let StrPart::Expr(value) = part {
                        let ty = self.expr(value, None);
                        let message = format!("`{}` cannot be written as text", self.show(&ty));
                        if matches!(ty.present(), Ty::Void | Ty::Func { .. } | Ty::Task(..) | Ty::Sender(_) | Ty::Receiver(_) | Ty::Buffer(_) | Ty::File | Ty::Range) {
                            self.error(value.span, message);
                        } else if matches!(ty.present(), Ty::Mutex(_) | Ty::Actor(_) | Ty::Shared(..) | Ty::Atomic) {
                            self.error_help(value.span, message, "read its value with `.get()`");
                        } else if *ty.present() == Ty::Bytes {
                            self.error_help(value.span, message, "write `.hex()` or `.length`");
                        } else if self.entity_of(ty.present()).is_some() {
                            self.error_help(value.span, message, "write one of its fields instead");
                        }
                    }
                }
                Ty::Str
            }
            ExprKind::SelfValue => match self.body.this.clone() {
                Some(ty) => {
                    self.uses_self(span);
                    ty
                }
                None => {
                    self.error(span, "`self` exists only inside a type");
                    Ty::Unknown
                }
            },
            ExprKind::Name(name) => match self.local(name) {
                Some(index) if expected == Some(&Ty::Scope) && self.body.locals[index].ty == Ty::Scope => {
                    self.uses_local(index, span);
                    self.body.locals[index].used = true;
                    Ty::Scope
                }
                _ => self.name_value(name, span),
            },
            ExprKind::Variant(_) => self.variant_value(expr, &[], expected),
            ExprKind::Call { function, args, .. } if matches!(function.kind, ExprKind::Variant(_)) => {
                self.separate(|c| c.variant_value(function, args, expected))
            }
            ExprKind::Member { .. } | ExprKind::Index { .. } | ExprKind::Call { .. } => {
                let (ty, stops) = self.chain(expr, expected);
                // A call that returns nothing still does so when `?.` skips it.
                if stops && ty != Ty::Void { ty.optional() } else { ty }
            }
            ExprKind::List(items) => self.list_value(items, expected, span),
            ExprKind::Map(entries) => self.map_value(entries, expected, span),
            ExprKind::Range { start, end, .. } => {
                for bound in [start, end].into_iter().flatten() {
                    self.separate(|c| c.check(bound, &Ty::Int));
                }
                Ty::Range
            }
            ExprKind::Tuple(parts) => {
                let types = match expected.map(Ty::present) {
                    Some(Ty::Tuple(types)) if types.len() == parts.len() => types.iter().map(Some).collect(),
                    _ => vec![None; parts.len()],
                };
                Ty::Tuple(parts.iter().zip(types).map(|(p, t)| self.element_value(p, t)).collect())
            }
            ExprKind::With { object, fields } => self.with_value(object, fields),
            ExprKind::Unary { op: UnaryOp::Not, value } => {
                self.check(value, &Ty::Bool);
                Ty::Bool
            }
            ExprKind::Unary { op: UnaryOp::Negate, value } => {
                if let ExprKind::Int(text) = &value.kind {
                    return self.whole_number(text, true, expected, span);
                }
                let ty = self.expr(value, expected);
                let unsigned = matches!(ty, Ty::Sized(name) if name.starts_with('U'));
                if ty != Ty::Unknown && (!ty.is_number() || unsigned) {
                    let message = format!("`{}` cannot be negated", self.show(&ty));
                    self.error(span, message);
                    return Ty::Unknown;
                }
                ty
            }
            ExprKind::Binary { op, left, right } => self.binary(*op, left, right, expected),
            ExprKind::Try(value) => {
                let is_loop_head = std::mem::take(&mut self.in_loop_head);
                let (ty, mut sink) = self.collect(|c| c.expr(value, expected));
                if let (true, Ty::Pipeline(_, fails)) = (is_loop_head, &ty) {
                    sink.fails.extend(fails.iter().cloned());
                }
                if let (true, Some(iterated)) = (is_loop_head, self.iterated(&ty)) {
                    sink.fails.extend(iterated.fails);
                }
                if sink.fails.is_empty() && !sink.unknown {
                    let start = Span::new(span.start, span.start + "try".len());
                    self.error_help(start, "nothing here can fail", "remove the `try`");
                }
                let mut fails = sink.fails;
                if sink.unknown {
                    fails.push(Ty::Unknown);
                }
                self.leave_with(fails, span);
                ty
            }
            ExprKind::Fallback { value, fallback } => {
                // A block states what it gives, and here that may be `none`.
                let wanted = expected.map(|t| t.clone().optional());
                let ty = self.expr(value, wanted.as_ref());
                if !ty.is_optional() && !matches!(ty, Ty::Unknown | Ty::Never) {
                    let message = format!("this `{}` is never `none`, so `??` does nothing", self.show(&ty));
                    self.error_help(value.span, message, "remove the `??` and what follows it");
                }
                self.fallback(ty.present().clone(), ty == Ty::None, fallback, expected)
            }
            ExprKind::Catch { value, fallback } => {
                let (ty, _) = self.caught(value, expected);
                if ty == Ty::Void && !is_jump(fallback) {
                    self.maybe(|c| c.expr(fallback, None));
                    self.error_help(fallback.span, "there is no value to replace here", "use `catch e { ... }`");
                    return Ty::Void;
                }
                self.fallback(ty, false, fallback, expected)
            }
            ExprKind::CatchBlock { value, error, body } => {
                let (ty, error_type) = self.caught(value, expected);
                let result = self.maybe(|c| {
                    c.body.left = false;
                    c.scoped(|c| {
                        c.declare(error, error_type, Kind::Constant);
                        // A call that always fails has no value either, but the block may supply one.
                        let gives_value = matches!(body.stmts.last(), Some(Stmt { kind: StmtKind::Expr(_), .. }));
                        if ty == Ty::Void || (ty == Ty::Never && !gives_value) {
                            c.block(body);
                            return Ty::Void;
                        }
                        c.value_block(body, expected.or((ty != Ty::Never).then_some(&ty)))
                    })
                });
                self.join(&ty, &result).unwrap_or(ty)
            }
            ExprKind::Closure { params, types, body } => self.closure(params, types, body, expected, span),
            ExprKind::If { name, condition, then, otherwise } => {
                let Some(otherwise) = otherwise else {
                    let count = self.errors.len();
                    self.expr_stmt(expr);
                    self.errors.truncate(count);
                    self.error_help(span, "an `if` used as a value needs an `else`", "add `else { ... }`");
                    return Ty::Unknown;
                };
                let (a, b) = self.branches(
                    name,
                    condition,
                    |c| c.value_block(then, expected),
                    |c| c.branch(otherwise, expected),
                );
                self.merge(vec![(a, then.span), (b, otherwise.span)], expected)
            }
            ExprKind::Match { value, arms } => {
                let results = self.match_arms(value, arms, span, |c, body| c.branch(body, expected));
                self.merge(results, expected)
            }
            ExprKind::Block(block) => self.value_block(block, expected),
            ExprKind::Parallel(works) => self.parallel_values(works, expected, span),
            ExprKind::Unsafe(block) => {
                let outer = std::mem::replace(&mut self.body.in_unsafe, true);
                let ty = self.value_block(block, expected);
                self.body.in_unsafe = outer;
                ty
            }
            ExprKind::Return(value) => {
                self.return_value(value.as_deref(), span);
                Ty::Never
            }
            ExprKind::Fail(value) => {
                let ty = self.separate(|c| c.expr(value, None));
                if self.can_be_error(&ty) {
                    self.leave_with(vec![ty], span);
                } else {
                    let message = format!("`{}` cannot be an error", self.show(&ty));
                    self.error_help(value.span, message, "use a `data` or `enum` value");
                }
                Ty::Never
            }
            ExprKind::Break | ExprKind::Continue => {
                let is_break = expr.kind == ExprKind::Break;
                if is_break && self.body.in_parallel_for && self.body.loops.len() == 1 {
                    self.error_help(span, "`break` cannot end a `parallel for`", "other elements are already being worked on; use an ordinary `for`, or `fail`");
                    return Ty::Never;
                }
                match self.body.loops.last_mut() {
                    Some(broken) => *broken |= is_break,
                    None => {
                        let word = if is_break { "break" } else { "continue" };
                        self.error(span, format!("`{word}` works only inside a loop"));
                    }
                }
                Ty::Never
            }
        }
    }

    fn whole_number(&mut self, text: &str, negative: bool, expected: Option<&Ty>, span: Span) -> Ty {
        let ty = match expected.map(Ty::present) {
            Some(ty) if ty.is_number() => ty.clone(),
            Some(ty) if self.is_open_number(ty) => {
                if !self.beside {
                    self.asks(&ty.clone(), span);
                }
                ty.clone()
            }
            Some(Ty::Unknown) => return Ty::Unknown,
            _ => Ty::Int,
        };
        let value = text.parse::<i128>().map(|v| if negative { -v } else { v });
        if let Some((low, high)) = ty.range()
            && !value.is_ok_and(|v| (low..=high).contains(&v))
        {
            let message = format!("this number does not fit in `{}`", self.show(&ty));
            self.error_help(span, message, format!("it holds {low} to {high}"));
        }
        ty
    }

    fn return_value(&mut self, value: Option<&Expr>, span: Span) {
        if self.body.in_parallel_for {
            self.error_help(span, "`return` cannot leave a `parallel for`", "other elements are already being worked on; `continue` goes to the next one");
            value.iter().for_each(|v| { self.expr(v, None); });
            return;
        }
        let expected = self.body.exits.expected.clone();
        match (value, expected) {
            (Some(value), Some(Ty::Void)) => {
                self.expr(value, None);
                self.error_help(value.span, "nothing can be returned here", "remove the value, or state a return type");
            }
            (Some(value), Some(ty)) => self.separate(|c| c.check(value, &ty)),
            (Some(value), None) => {
                let seen = self.body.exits.seen.clone();
                let ty = self.separate(|c| c.expr(value, seen.as_ref()));
                self.see_result(ty, value.span);
            }
            (None, Some(Ty::Void | Ty::Unknown)) => {}
            (None, Some(ty)) => {
                let message = format!("this must return a `{}`", self.show(&ty));
                self.error(span, message);
            }
            (None, None) => self.see_result(Ty::Void, span),
        }
    }

    fn see_result(&mut self, ty: Ty, span: Span) {
        let seen = self.body.exits.seen.clone().unwrap_or(Ty::Never);
        match self.join(&seen, &ty) {
            Some(joined) => self.body.exits.seen = Some(joined),
            None => {
                let message = format!("this returns `{}`, but an earlier `return` gives `{}`", self.show(&ty), self.show(&seen));
                self.error_help(span, message, "replace `func` with the return type you want");
            }
        }
    }

    /// The type of `value ?? fallback`, or of `value catch fallback`.
    fn fallback(&mut self, value: Ty, only_none: bool, fallback: &Expr, expected: Option<&Ty>) -> Ty {
        let other = self.maybe(|c| c.expr(fallback, Some(expected.unwrap_or(&value))));
        if only_none {
            return other;
        }
        match self.join(&value, &other) {
            Some(ty) => ty,
            None if expected.is_some_and(|e| self.fits(&value, e) && self.fits(&other, e)) => {
                expected.cloned().unwrap_or(Ty::Unknown)
            }
            None => {
                self.mismatch(&other, &value, fallback.span);
                value
            }
        }
    }

    /// Checks code followed by `catch`. Returns its type and the type of the caught error.
    fn caught(&mut self, value: &Expr, expected: Option<&Ty>) -> (Ty, Ty) {
        let (ty, mut sink) = self.collect(|c| c.expr(value, expected));
        let error = match (sink.unknown, sink.fails.len()) {
            (true, _) => Ty::Unknown,
            (false, 0) => {
                self.error_help(value.span, "nothing here can fail", "remove the `catch` and what follows it");
                Ty::Unknown
            }
            (false, 1) => sink.fails.remove(0),
            _ => Ty::Errors(sink.fails),
        };
        (ty, error)
    }

    /// Whether the value whose member this is has something with this name that can take so many values.
    fn takes(&self, name: &str, count: usize) -> bool {
        match self.body.this.as_ref().map(|this| self.member(this, name)) {
            Some(Found::Function(id, _)) => self.functions[id].decl.params.len() == count,
            Some(Found::TraitFunction(function, _) | Found::Library(function, _)) => function.params.len() == count,
            Some(Found::Value { .. }) => true,
            Some(Found::Nothing) | None => false,
        }
    }

    /// `self.name` for a name alone, if it is something that the library gives this type.
    fn own_library(&mut self, name: &str, span: Span) -> Option<Expr> {
        let this = self.body.this.clone()?;
        if !matches!(self.member(&this, name), Found::Library(..)) {
            return None;
        }
        self.globals.insert(span, Global::Own);
        let object = Box::new(Expr { kind: ExprKind::SelfValue, span });
        Some(Expr { kind: ExprKind::Member { object, name: Name { text: name.into(), span }, optional: false }, span })
    }

    fn name_value(&mut self, name: &str, span: Span) -> Ty {
        if let Some(index) = self.local(name) {
            let present = self.body.present.contains(name);
            if self.body.locals[index].ty == Ty::Scope {
                self.error_help(span, format!("`{name}` is a scope, which can only start tasks or go to a function that takes a `Scope`"), format!("write `{name}.spawn(() => ...)`"));
                return Ty::Unknown;
            }
            self.uses_local(index, span);
            self.share_buffer(index);
            self.uses_in_pure(index, span);
            let local = &mut self.body.locals[index];
            local.used = true;
            return if present { local.ty.present().clone() } else { local.ty.clone() };
        }
        if let Some(this) = self.body.this.clone() {
            match self.member(&this, name) {
                Found::Nothing | Found::Library(..) => {}
                found => {
                    self.uses_self(span);
                    self.remember(&this, &found, name, span);
                    if let Found::Value { computed: true, .. } = found {
                        self.uses_computed(&this, name, span);
                    }
                    let ty = self.found_value(found, name, span);
                    return if self.body.present.contains(name) { ty.present().clone() } else { ty };
                }
            }
        }
        if let Some((ty, id)) = self.names.constants.get(name) {
            self.globals.insert(span, Global::Constant(*id));
            return if self.body.present.contains(name) { ty.present().clone() } else { ty.clone() };
        }
        if let Some(&id) = self.names.functions.get(name) {
            self.globals.insert(span, Global::Function(id));
            return self.found_value(Found::Function(id, Known::new()), name, span);
        }
        if find_widget(name).is_some() && !self.names.types.contains_key(name) {
            self.error_help(span, format!("`{name}` is a widget, not a value"), "widgets stand on their own in a view");
            return Ty::Unknown;
        }
        if self.is_view(name) {
            self.error_help(span, format!("`{name}` is a view, not a value"), "views are used in other views");
            return Ty::Unknown;
        }
        if let Some(function) = library("Global", name) {
            return self.found_value(Found::Library(function, Known::new()), name, span);
        }
        if MODULES.iter().any(|(n, _)| *n == name) {
            self.error_help(span, format!("`{name}` is a module, not a value"), "use something from it, as in `fs.read_text(path)`");
            return Ty::Unknown;
        }
        if self.names.types.contains_key(name) || self.is_builtin_type(name) {
            if self.names.types.get(name) == Some(&None) {
                return Ty::Unknown;
            }
            self.error_help(span, format!("`{name}` is a type, not a value"), format!("write `{name}(...)` to make one"));
            return Ty::Unknown;
        }
        if let Some(own) = self.own_library(name, span) {
            return self.expr(&own, None);
        }
        if self.explain_hidden(name, span) {
            return Ty::Unknown;
        }
        let diag = Diag::new(span, format!("there is nothing named `{name}` here"));
        if self.module == 0 && self.top_names.contains(name) && !self.body.is_entry {
            self.errors.push(diag.help("the entry file's statements are not visible in functions; pass it as a parameter"));
            return Ty::Unknown;
        }
        // Earlier drafts of the language had it.
        if name == "same" {
            self.errors.push(diag.help("`a == b` tells whether two names stand for the same entity"));
            return Ty::Unknown;
        }
        let mut known: Vec<String> = self.body.locals.iter().map(|l| l.name.clone()).collect();
        known.extend(self.names.functions.keys().chain(self.names.constants.keys()).cloned());
        known.extend(MODULES.iter().map(|(n, _)| n.to_string()).chain(["print".to_string()]));
        self.errors.push(suggest(diag, name, known.iter().map(String::as_str)));
        Ty::Unknown
    }

    /// Something found by name, used as a value rather than called.
    fn found_value(&mut self, found: Found<'a>, name: &str, span: Span) -> Ty {
        let signature = match found {
            Found::Value { ty, .. } => {
                if self.holds_function(&ty, &mut Vec::new()) {
                    self.impure(span, format!("uses the function in `{name}`, which may do anything"));
                }
                return ty;
            }
            Found::Nothing => return Ty::Unknown,
            Found::Function(id, known) => {
                self.calls(id, span);
                self.named.insert(span, Some(id));
                if self.functions[id].outer.iter().any(|(_, b)| b.contains(&Bound::Number)) {
                    self.must_not_ask.push((self.functions[id].node, span, name.into()));
                }
                if self.functions[id].foreign.is_some() && self.body.in_unsafe {
                    // Otherwise it could be called outside `unsafe`.
                    self.error_help(span, format!("`{name}` is foreign code, so it cannot be passed around"), "write a function that calls it");
                }
                fill_signature(self.signature(id, span), &known)
            }
            Found::TraitFunction(function, known) => {
                self.unknown_effects(function, span);
                if function.pure {
                    self.named.insert(span, None);
                }
                fill_signature(self.trait_function(function), &known)
            }
            Found::Library(function, known) => {
                let mut signature = self.bare_signature(function, true);
                if has_attribute(function, "io") {
                    self.impure(span, format!("uses `{name}`"));
                }
                if has_attribute(function, "called") {
                    self.error_help(span, format!("`{name}` must be called"), "add `()`");
                    return Ty::Unknown;
                }
                for param in &mut signature.params {
                    param.ty = param.ty.fill(&known);
                }
                signature.result = signature.result.fill(&known);
                if has_attribute(function, "number") {
                    self.asks(&signature.result.clone(), span);
                }
                self.notes.insert(span, signature.result.clone());
                signature
            }
        };
        if !signature.generics.is_empty() {
            self.error_help(span, format!("`{name}` has type parameters, so it cannot be passed around"), format!("wrap it, as in `x => {name}(x)`"));
            return Ty::Unknown;
        }
        let params = signature.params.into_iter().map(|p| p.ty).collect();
        Ty::Func { pure: false, sendable: false, params, result: Box::new(signature.result), fails: signature.fails }
    }

    fn calls(&mut self, id: usize, span: Span) {
        let info = &self.functions[id];
        let (node, name, foreign) = (info.node, info.decl.name.text.clone(), info.foreign.is_some());
        if foreign && !self.body.in_unsafe {
            self.error_help(span, format!("`{name}` is foreign code"), "call it inside `unsafe { ... }`");
        }
        self.effects[self.body.node].calls.push((node, span, name));
    }

    /// The type of a function where a pure one is expected. Closures know it already, and for others this looks at what they name.
    fn as_pure(&mut self, expr: &Expr, ty: Ty, expected: Option<&Ty>) -> Ty {
        let Some(Ty::Func { pure: true, .. }) = expected.map(Ty::present) else { return ty };
        let Ty::Func { pure: false, sendable, params, result, fails } = ty else { return ty };
        let at = if let ExprKind::Member { name, .. } = &expr.kind { name.span } else { expr.span };
        let found = match &expr.kind {
            ExprKind::Name(name) if self.local(name).is_some() => None,
            ExprKind::Name(_) | ExprKind::Member { .. } => self.named.get(&at).copied(),
            _ => None,
        };
        if let Some(Some(id)) = found {
            let info = &self.functions[id];
            self.must_be_pure.push((info.node, expr.span, format!("`{}`", info.decl.name.text)));
        }
        Ty::Func { pure: found.is_some(), sendable, params, result, fails }
    }

    /// What a closure that must be pure uses from around it may not have effects, and may not change.
    fn uses_in_pure(&mut self, index: usize, span: Span) {
        if self.body.pure_border.is_none_or(|border| index >= border) {
            return;
        }
        let (name, ty) = (self.body.locals[index].name.clone(), self.body.locals[index].ty.clone());
        if self.holds_function(&ty, &mut Vec::new()) {
            self.impure(span, format!("uses the function in `{name}`, which may do anything"));
        } else if matches!(ty.present(), Ty::Buffer(_) | Ty::Generic(ITERATE, _)) {
            self.impure(span, format!("uses `{name}`, which is outside it and can change"));
        }
    }

    /// A trait function may do anything unless it is marked `pure`.
    fn unknown_effects(&mut self, function: &Function, span: Span) {
        if !function.pure {
            self.impure(span, format!("calls `{}`, which its trait does not mark `pure`", function.name.text));
        }
    }

    fn variant_value(&mut self, expr: &Expr, args: &[Arg], expected: Option<&Ty>) -> Ty {
        let ExprKind::Variant(name) = &expr.kind else { return Ty::Unknown };
        let Some(ty) = expected.map(|t| t.present().clone()) else {
            self.quiet_args(args);
            self.error_help(expr.span, format!("the type of `.{}` is not clear here", name.text), format!("write the enum too, as in `Shape.{}`", name.text));
            return Ty::Unknown;
        };
        match self.variant(&ty, name) {
            Some((i, _)) if matches!(ty, Ty::Generic(..)) => {
                let made = self.make_generic(&format!(".{}", name.text), ty.id().unwrap(), Some(i), &[], args, expr.span, Some(&ty));
                self.notes.insert(expr.span, made.clone());
                made
            }
            Some((_, fields)) => {
                self.notes.insert(expr.span, ty.clone());
                self.build(&name.text, fields, args, expr.span);
                ty
            }
            None => {
                self.quiet_args(args);
                Ty::Unknown
            }
        }
    }

    fn quiet_args(&mut self, args: &[Arg]) {
        for arg in args {
            let count = self.errors.len();
            self.expr(&arg.value, None);
            // Without a known parameter these say little.
            let errors = self.errors.split_off(count);
            self.errors.extend(errors.into_iter().filter(|e| e.message.starts_with("there is no")));
        }
    }

    /// Checks the arguments that make a `data` or variant value.
    /// Makes a value of a type with type parameters. `variant` is the place of an enum's variant.
    #[allow(clippy::too_many_arguments)]
    fn make_generic(&mut self, name: &str, id: usize, variant: Option<usize>, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let params = match (&self.types[id].kind, variant) {
            (TypeKindInfo::Data(fields), _) => fields.clone(),
            (TypeKindInfo::Entity(entity), _) => entity.header.clone(),
            (TypeKindInfo::Enum(all), Some(i)) => all[i].1.clone(),
            _ => Vec::new(),
        };
        let mut known = Known::new();
        if let Some(Ty::Generic(other, stands_for)) = expected.map(Ty::present)
            && *other == id
            && types.is_empty()
        {
            known = self.types[id].known(stands_for);
            known.retain(|_, ty| !is_open(ty) && !ty.is_unknown());
        }
        // What the context says was checked there.
        let generics = self.types[id].generics.iter().map(|(n, bounds)| (n.clone(), if known.contains_key(n) { Vec::new() } else { bounds.clone() })).collect();
        let signature = Signature {
            name: name.into(),
            generics,
            params,
            result: self.whole_type(id),
            fails: Vec::new(),
            passes_errors: false,
        };
        self.call(signature, known, types, args, span, None)
    }

    fn build(&mut self, name: &str, fields: Vec<ParamInfo>, args: &[Arg], span: Span) {
        let signature = Signature {
            name: name.into(),
            generics: Vec::new(),
            params: fields,
            result: Ty::Void,
            fails: Vec::new(),
            passes_errors: false,
        };
        self.call(signature, Known::new(), &[], args, span, None);
    }

    fn element_value(&mut self, value: &Expr, expected: Option<&Ty>) -> Ty {
        match expected {
            Some(ty) => {
                self.check(value, ty);
                ty.clone()
            }
            None => self.expr(value, None),
        }
    }

    /// The common type of a list's elements, or of a map's keys or values.
    fn common<'e>(&mut self, items: impl Iterator<Item = &'e Expr>, expected: Option<&Ty>, what: &str) -> Ty {
        let mut all = Ty::Never;
        for item in items {
            let guide = expected.cloned().or_else(|| (all != Ty::Never).then(|| all.clone()));
            let ty = match expected {
                Some(_) => self.element_value(item, expected),
                None => self.expr(item, guide.as_ref()),
            };
            if ty.is_optional() {
                self.error_help(item.span, format!("{what} cannot hold optional values"), "add `?? ...`, or leave it out");
                all = Ty::Unknown;
                continue;
            }
            match self.join(&all, &ty) {
                Some(joined) => all = joined,
                None => {
                    let message = format!("this is `{}`, but the ones before are `{}`", self.show(&ty), self.show(&all));
                    self.error(item.span, message);
                }
            }
        }
        all
    }

    fn list_value(&mut self, items: &[Expr], expected: Option<&Ty>, span: Span) -> Ty {
        if let Some(ty) = expected.map(Ty::present)
            && let Some(element) = collected(ty)
        {
            self.common(items.iter(), Some(&element), "a collection");
            return ty.clone();
        }
        let element = match expected.map(Ty::present) {
            Some(Ty::List(element)) => Some((**element).clone()),
            Some(Ty::Unknown) => Some(Ty::Unknown),
            _ => None,
        };
        let found = self.common(items.iter(), element.as_ref(), "a list");
        if let Some(element) = element {
            return Ty::List(Box::new(element));
        }
        if items.is_empty() {
            self.error_help(span, "the type of this empty list is not clear", "state it, as in `Int[] numbers`");
            return Ty::Unknown;
        }
        Ty::List(Box::new(found))
    }

    fn map_value(&mut self, entries: &[(Expr, Expr)], expected: Option<&Ty>, span: Span) -> Ty {
        let (key, value) = match expected.map(Ty::present) {
            Some(ty) if let Some((key, value)) = literal_parts(ty) => (Some(key), Some(value)),
            Some(Ty::Unknown) => (Some(Ty::Unknown), Some(Ty::Unknown)),
            _ => (None, None),
        };
        let found_key = self.common(entries.iter().map(|(k, _)| k), key.as_ref(), "a map");
        let found_value = self.common(entries.iter().map(|(_, v)| v), value.as_ref(), "a map");
        if let (Some(key), Some(value)) = (key, value) {
            return expected.map(Ty::present).filter(|t| literal_parts(t).is_some()).cloned().unwrap_or(Ty::Map(Box::new(key), Box::new(value)));
        }
        if entries.is_empty() {
            self.error_help(span, "the type of this empty map is not clear", "state it, as in `Map<String, Int> counts`");
            return Ty::Unknown;
        }
        if !self.satisfies(&found_key, &Bound::Hash) {
            let message = format!("`{}` cannot be the key of a map", self.show(&found_key));
            self.error(span, message);
        }
        Ty::Map(Box::new(found_key), Box::new(found_value))
    }

    fn with_value(&mut self, object: &Expr, changes: &[(Vec<Name>, Expr)]) -> Ty {
        let ty = self.expr(object, None);
        if self.data_fields(&ty).is_none() && ty != Ty::Unknown {
            let message = format!("`with` copies `data` values, and this is `{}`", self.show(&ty));
            self.error(object.span, message);
            changes.iter().for_each(|(_, value)| drop(self.expr(value, None)));
            return ty;
        }
        fn text(path: &[Name]) -> Vec<&str> {
            path.iter().map(|n| n.text.as_str()).collect()
        }
        let mut is_ruled = ty.id().is_some_and(|id| self.data_rules.contains_key(&id));
        for (i, (path, value)) in changes.iter().enumerate() {
            let (this, last) = (text(path), &path[path.len() - 1]);
            if let Some((other, _)) = changes[..i].iter().find(|(p, _)| text(p).starts_with(&this) || this.starts_with(&text(p))) {
                let message = if other.len() == path.len() { format!("`{}` is given twice", this.join(".")) } else { format!("`{}` and `{}` are both given", text(other).join("."), this.join(".")) };
                self.error(last.span, message);
            }
            match self.field_at(&ty, path) {
                Some(field) => self.check(value, &field),
                None => drop(self.expr(value, None)),
            }
            let mut inner = ty.clone();
            for name in &path[..path.len() - 1] {
                let found = self.data_fields(&inner).and_then(|all| all.into_iter().find(|f| f.name == name.text));
                let Some(field) = found else { break };
                inner = field.ty;
                is_ruled |= inner.id().is_some_and(|id| self.data_rules.contains_key(&id));
            }
        }
        if is_ruled {
            self.raise(&[self.rule_broken()], object.span);
        }
        ty
    }

    /// The type of a field inside `data` inside `data`.
    fn field_at(&mut self, ty: &Ty, path: &[Name]) -> Option<Ty> {
        let mut ty = ty.clone();
        for (i, name) in path.iter().enumerate() {
            if ty.is_unknown() {
                return None;
            }
            let Some(fields) = self.data_fields(&ty) else {
                let help = if ty.is_optional() { "it may be `none`; check it first" } else { "only a field of `data` can be changed in a copy" };
                self.error_help(path[i - 1].span, format!("`{}` is `{}`, so `with` cannot change a part of it", path[i - 1].text, self.show(&ty)), help);
                return None;
            };
            match fields.into_iter().find(|f| f.name == name.text) {
                Some(field) => ty = field.ty,
                None => {
                    self.no_member(&ty, name);
                    return None;
                }
            }
        }
        Some(ty)
    }

    fn closure(&mut self, params: &[Name], written: &[Type], body: &Body_, expected: Option<&Ty>, span: Span) -> Ty {
        let stated: Vec<Ty> = written.iter().map(|t| self.resolve(t)).collect();
        let (types, result) = match expected.map(Ty::present) {
            Some(Ty::Func { params: types, result, .. }) => {
                if types.len() != params.len() {
                    let message = format!("this closure takes {}, but {} expected", count(params.len(), "value"), if types.len() == 1 { "1 is".into() } else { format!("{} are", types.len()) });
                    self.error(span, message);
                }
                let result = (!is_open(result)).then(|| (**result).clone());
                let mut types = types.clone();
                for ((ty, stated), written) in types.iter_mut().zip(&stated).zip(written) {
                    if is_open(ty) {
                        *ty = stated.clone();
                    } else if ty != stated && !ty.is_unknown() && !stated.is_unknown() {
                        let message = format!("this parameter is `{}` here, not `{}`", self.show(ty), self.show(stated));
                        self.error_help(written.span, message, "leave out the types, or change this one");
                    }
                }
                if types.iter().any(is_open) {
                    self.error_help(span, "the types of this closure's parameters are not clear", "state the type parameters, as in `name<Int>(...)`");
                    types.fill(Ty::Unknown);
                }
                (types, result)
            }
            _ if !stated.is_empty() => (stated.clone(), None),
            other => {
                if !params.is_empty() && other != Some(&Ty::Unknown) {
                    let message = "the types of this closure's parameters are not clear";
                    self.error_help(span, message, "state them, as in `(Int x) => ...`, or pass it directly to the function that uses it");
                }
                (Vec::new(), None)
            }
        };
        let is_pure = matches!(expected.map(Ty::present), Some(Ty::Func { pure: true, .. }));
        let (outer_node, outer_border) = (self.body.node, self.body.pure_border);
        if is_pure {
            self.body.node = self.node();
            self.body.pure_border = Some(self.body.locals.len());
            self.must_be_pure.push((self.body.node, span, "this function".into()));
        }
        let exits = Exits { expected: result, ..Exits::default() };
        let outer_exits = std::mem::replace(&mut self.body.exits, exits);
        let outer_loops = std::mem::take(&mut self.body.loops);
        let outer_left = self.body.left;
        let outer_action = std::mem::replace(&mut self.body.in_action, false);
        let outer_view = std::mem::replace(&mut self.body.in_view, false);
        let outer_binding = std::mem::replace(&mut self.body.binding, false);
        let is_parallel_for = std::mem::take(&mut self.opens_parallel_for);
        let outer_parallel_for = std::mem::replace(&mut self.body.in_parallel_for, is_parallel_for);
        let outer_present = self.body.present.clone();
        // A variable may have changed by the time the closure runs.
        let variables: HashSet<String> =
            self.body.locals.iter().filter(|l| l.kind == Kind::Variable).map(|l| l.name.clone()).collect();
        self.body.present.retain(|n| !variables.contains(n));
        self.open_border(false);
        let (result, fails) = self.separate(|c| {
            c.scoped(|c| {
                for (i, name) in params.iter().enumerate() {
                    // A wrong type was reported above; the body is read as it was meant.
                    let ty = stated.get(i).or(types.get(i)).cloned().unwrap_or(Ty::Unknown);
                    c.declare(name, ty, Kind::Parameter);
                }
                c.function_body(body, span)
            })
        });
        if is_pure && let Some(name) = self.changed_outside() {
            self.impure(span, format!("changes `{name}`, which is outside it"));
        }
        (self.body.node, self.body.pure_border) = (outer_node, outer_border);
        self.close_closure(span);
        self.body.exits = outer_exits;
        self.body.loops = outer_loops;
        self.body.left = outer_left;
        self.body.in_action = outer_action;
        self.body.in_view = outer_view;
        self.body.binding = outer_binding;
        self.body.in_parallel_for = outer_parallel_for;
        self.body.present = outer_present;
        let params = (0..params.len()).map(|i| types.get(i).cloned().unwrap_or(Ty::Unknown)).collect();
        Ty::Func { pure: is_pure, sendable: false, params, result: Box::new(result), fails }
    }

    fn binary(&mut self, op: BinaryOp, left: &Expr, right: &Expr, expected: Option<&Ty>) -> Ty {
        use BinaryOp::*;
        if matches!(op, And | Or) {
            self.check(left, &Ty::Bool);
            let (yes, no) = self.learn(left);
            self.maybe(|c| {
                c.body.present.extend(if op == And { yes } else { no });
                c.check(right, &Ty::Bool);
            });
            return Ty::Bool;
        }
        let compares = matches!(op, Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual);
        let guide = if compares { None } else { expected.map(Ty::present).filter(|t| self.is_numeric(t) || matches!(t, Ty::List(_)) || collected(t).is_some()) };
        // A literal takes the type of the other side, so look at the other side first.
        let (a, b) = if is_flexible(left) && !is_flexible(right) {
            let b = self.expr(right, guide);
            (self.number_beside(left, b.present()), b)
        } else {
            let a = self.expr(left, guide);
            let by = self.operand(op, &a);
            let b = self.number_beside(right, by.as_ref().unwrap_or(a.present()));
            (a, b)
        };
        if !compares {
            return self.arithmetic(op, &a, &b, left.span, right.span);
        }
        if a.is_unknown() || b.is_unknown() || a == Ty::Never || b == Ty::Never {
            return Ty::Bool;
        }
        let span = left.span.to(right.span);
        if matches!(op, Equal | NotEqual) {
            self.equality(&a, &b, span);
        } else if a != b || !self.satisfies(&a, &Bound::Ord) {
            let optional = if a.is_optional() { Some(left.span) } else { b.is_optional().then_some(right.span) };
            if let Some(span) = optional {
                self.error_help(span, "this may be `none`, so it has no order", "add `?? ...` or check it first");
            } else {
                let message = if a == b { format!("`{}` has no order", self.show(&a)) } else { self.differ(&a, &b) };
                let diag = Diag::new(span, message);
                let is_own = a == b && a.id().is_some_and(|id| matches!(self.types[id].kind, TypeKindInfo::Data(_) | TypeKindInfo::Enum(_)));
                self.errors.push(if is_own { diag.help(format!("give it one with `: Ord` where `{}` is declared", self.show(&a))) } else { diag });
            }
        }
        Ty::Bool
    }

    fn differ(&self, a: &Ty, b: &Ty) -> String {
        format!("`{}` and `{}` cannot be compared", self.show(a), self.show(b))
    }

    fn equality(&mut self, a: &Ty, b: &Ty, span: Span) {
        if *a == Ty::None || *b == Ty::None {
            let other = if *a == Ty::None { b } else { a };
            if !other.is_optional() {
                let message = format!("this `{}` is never `none`", self.show(other));
                self.error_help(span, message, "remove the check");
            }
            return;
        }
        if a.present() != b.present() {
            let message = self.differ(a, b);
            self.error(span, message);
        } else if !self.satisfies(a, &Bound::Eq) {
            let message = format!("`{}` cannot be compared", self.show(a));
            self.error(span, message);
        }
    }

    /// Checks one side of a calculation or comparison. `other` is the type of the other side, which a number takes too.
    fn number_beside(&mut self, expr: &Expr, other: &Ty) -> Ty {
        let is_number = match &expr.kind {
            ExprKind::Unary { op: UnaryOp::Negate, value } => matches!(value.kind, ExprKind::Int(_)),
            kind => matches!(kind, ExprKind::Int(_)),
        };
        let outer = std::mem::replace(&mut self.beside, is_number);
        let ty = self.expr(expr, Some(other));
        self.beside = outer;
        ty
    }

    /// What the right side of `+`, `-` or `*` must be if the left side has one of the program's own types.
    fn operand(&self, op: BinaryOp, a: &Ty) -> Option<Ty> {
        let (_, id, _) = operator_law(op)?;
        self.trait_of(a, id)?.pop()
    }

    fn arithmetic(&mut self, op: BinaryOp, a: &Ty, b: &Ty, left: Span, right: Span) -> Ty {
        use BinaryOp::*;
        if a.is_unknown() || b.is_unknown() || *a == Ty::Never || *b == Ty::Never {
            return Ty::Unknown;
        }
        let sign = match op {
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Rem => "%",
            AddWrap => "+%",
            SubWrap => "-%",
            _ => "*%",
        };
        for (ty, span) in [(a, left), (b, right)] {
            if ty.is_optional() {
                self.error_help(span, format!("this may be `none`, so `{sign}` cannot use it"), "add `?? ...` or check it first");
                return Ty::Unknown;
            }
        }
        let whole_only = matches!(op, Rem | AddWrap | SubWrap | MulWrap);
        if *a == Ty::Decimal || *b == Ty::Decimal {
            match (op, a, b) {
                (Add | Sub | Mul, Ty::Decimal, Ty::Decimal) => return Ty::Decimal,
                (Mul, Ty::Decimal, other) | (Mul, other, Ty::Decimal) if other.is_whole() => return Ty::Decimal,
                _ => {}
            }
        } else if a == b && (a.is_number() && (!whole_only || a.is_whole()) || matches!(op, Add | Sub | Mul) && self.is_open_number(a)) {
            return a.clone();
        }
        match (op, a, b) {
            (Add | Sub, Ty::Duration, Ty::Duration) | (Mul, Ty::Duration, Ty::Int) | (Mul, Ty::Int, Ty::Duration) => return Ty::Duration,
            (Add | Sub, Ty::Instant, Ty::Duration) => return Ty::Instant,
            (Sub, Ty::Instant, Ty::Instant) => return Ty::Duration,
            _ => {}
        }
        if op == Add
            && let (Ty::List(_), Ty::List(_)) = (a, b)
            && a == b
        {
            return a.clone();
        }
        if matches!(op, Add | Sub) && matches!(a, Ty::Set(_) | Ty::Generic(HASH_SET | SORTED_SET, _) | Ty::Named(BIT_SET)) && a == b {
            return a.clone();
        }
        // A queue only takes more, and a bag also gives each back once.
        if a == b && (matches!((op, a), (Add, Ty::Generic(DEQUE | PRIORITY_QUEUE | BAG, _))) || matches!((op, a), (Sub, Ty::Generic(BAG, _)))) {
            return a.clone();
        }
        if let Some(wanted) = self.operand(op, a)
            && self.fits(b, &wanted)
        {
            return a.clone();
        }
        let message = format!("`{sign}` does not work with `{}` and `{}`", self.show(a), self.show(b));
        let diag = Diag::new(left.to(right), message);
        let own = |t: &Ty| t.id().is_some_and(|id| matches!(self.types[id].kind, TypeKindInfo::Data(_) | TypeKindInfo::Enum(_) | TypeKindInfo::Distinct(_)));
        self.errors.push(match (a, b) {
            _ if self.operand(op, b).is_some_and(|by| self.fits(a, &by)) => diag.help(format!("the `{}` comes first, as in `value {sign} 2`", self.show(b))),
            _ if own(a) && let Some((law, ..)) = operator_law(op).filter(|(_, id, _)| self.trait_of(a, *id).is_none()) => diag.help(format!("give `{}` a `{sign}` with `: {law}`", self.show(a))),
            _ if a == b && self.is_open_number(a) => diag.help("`T: Number` allows what all number types have: `+`, `-`, `*` and comparisons"),
            (Ty::Param(name), _) if a == b && operator_law(op).is_some() => diag.help(format!("write `{name}: Number` for the built-in numbers")),
            (Ty::Str, _) | (_, Ty::Str) if op == Add => diag.help("put both in one string, as in `\"{a}{b}\"`"),
            (Ty::Decimal, Ty::Float) | (Ty::Float, Ty::Decimal) => diag.help("`Decimal` is exact and `Float` is not; use `Decimal` for both"),
            (Ty::Decimal, _) | (_, Ty::Decimal) if op == Div => diag.help("say how many decimals to keep, as in `a.divide(b, decimals: 2)`"),
            (Ty::Decimal, other) | (other, Ty::Decimal) if other.is_whole() => diag.help("convert the whole number with `.to_decimal()`"),
            (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int) => diag.help("convert the `Int` with `.to_float()`"),
            (Ty::List(element), other) if op == Add && self.fits(other, element) => diag.help("put it in a list, as in `+ [item]`"),
            (Ty::Set(element), other) if matches!(op, Add | Sub) && self.fits(other, element) => diag.help(format!("put it in brackets, as in `{sign} [item]`")),
            (Ty::Set(a), Ty::List(b)) | (Ty::List(b), Ty::Set(a)) if a == b => diag.help("turn the list into a set with `.to_set()`"),
            _ => diag,
        });
        Ty::Unknown
    }

    // ------------------------------------------------------------ Members and calls

    /// Finds the members with this name that the program gave a type, and what their type parameters stand for.
    fn own_member(&self, ty: &Ty, name: &str) -> Option<(usize, Known)> {
        self.attached.iter().enumerate().filter(|(_, a)| self.has_member(a, name)).find_map(|(i, a)| Some((i, self.belongs(a, ty)?)))
    }

    /// Finds a function that one of the type's traits writes for it.
    fn default_member(&self, ty: &Ty, name: &str) -> Option<(&'a Function, Known)> {
        self.attached.iter().find_map(|a| {
            a.traits.iter().find_map(|(written, _)| {
                let id = written.id()?;
                let TypeKindInfo::Trait(functions) = self.types[id].kind else { return None };
                let function = functions.iter().find(|f| f.name.text == name && f.body.is_some())?;
                let known = self.belongs(a, ty)?;
                let args: Vec<Ty> = written.args().iter().map(|t| t.fill(&known)).collect();
                Some((function, self.types[id].known(&args)))
            })
        })
    }

    fn has_member(&self, attached: &Attached, name: &str) -> bool {
        attached.computed.iter().any(|c| c.name.text == name) || attached.functions.iter().any(|f| self.functions[*f].decl.name.text == name)
    }

    fn member(&self, ty: &Ty, name: &str) -> Found<'a> {
        if let Some(field) = self.data_fields(ty).and_then(|fields| fields.into_iter().find(|f| f.name == name)) {
            return Found::Value { ty: field.ty, computed: false };
        }
        if let Some(id) = ty.id()
            && id != ITERATE
            && let TypeKindInfo::Trait(functions) = self.types[id].kind
            && let Some(function) = functions.iter().find(|f| f.name.text == name)
        {
            return Found::TraitFunction(function, self.types[id].known(ty.args()));
        }
        if let Ty::Named(id) = ty {
            match &self.types[*id].kind {
                TypeKindInfo::Distinct(base) if name == "value" => {
                    return Found::Value { ty: base.clone(), computed: true };
                }
                _ => {}
            }
        }
        if let (Some(id), Some(entity)) = (ty.id(), self.entity_of(ty)) {
            let fill = |t: &Ty| t.fill(&self.types[id].known(ty.args()));
            if name == "id" {
                return Found::Value { ty: Ty::Id(id, ty.args().to_vec()), computed: true };
            }
            if let Some(field) = entity.fields.iter().find(|f| f.name == name) {
                return Found::Value { ty: fill(&field.ty), computed: false };
            }
            if let Some((_, ty)) = entity.views.iter().find(|(n, _)| n == name) {
                return Found::Value { ty: fill(ty), computed: true };
            }
        }
        if let Some((i, known)) = self.own_member(ty, name) {
            let attached = &self.attached[i];
            if let Some(computed) = attached.computed.iter().find(|c| c.name.text == name) {
                return Found::Value { ty: computed.ty.fill(&known), computed: true };
            }
            if let Some(&id) = attached.functions.iter().find(|f| self.functions[**f].decl.name.text == name) {
                return Found::Function(id, known);
            }
        }
        if let Some((function, known)) = self.default_member(ty, name) {
            return Found::TraitFunction(function, known);
        }
        if let Ty::Param(param) = ty {
            let bounds = self.body.generics.iter().find(|(n, _)| n == param).map_or(&[][..], |(_, b)| b);
            for bound in bounds {
                if let Bound::Trait(id, args) = bound
                    && *id != ITERATE
                    && let TypeKindInfo::Trait(functions) = self.types[*id].kind
                    && let Some(function) = functions.iter().find(|f| f.name.text == name)
                {
                    return Found::TraitFunction(function, self.types[*id].known(args));
                }
            }
        }
        let mut known = Known::new();
        let group = match ty {
            ty if let Some(name) = ty.id().and_then(collection_name) => {
                known.extend(self.types[ty.id().unwrap()].known(ty.args()));
                name
            }
            Ty::Generic(RESULT, args) => {
                known.extend([("T".to_string(), args[0].clone()), ("E".to_string(), args[1].clone())]);
                "Result"
            }
            Ty::Named(ORDER) => {
                known.insert("T".into(), ty.clone());
                "Order"
            }
            Ty::Str => "Text",
            Ty::Int | Ty::Sized(_) => "Whole",
            Ty::Decimal => "Decimal",
            Ty::Date => "Day",
            Ty::Duration => "Duration",
            Ty::Instant => "Instant",
            Ty::List(element) => {
                known.insert("T".into(), (**element).clone());
                "List"
            }
            Ty::Range => {
                known.insert("T".into(), Ty::Range);
                "Range"
            }
            Ty::Map(key, value) => {
                known.insert("K".into(), (**key).clone());
                known.insert("V".into(), (**value).clone());
                "Map"
            }
            Ty::Set(element) => {
                known.insert("T".into(), (**element).clone());
                "Set"
            }
            Ty::Buffer(element) => {
                known.insert("T".into(), (**element).clone());
                "Buffer"
            }
            Ty::Pipeline(item, fails) => {
                known.insert("T".into(), (**item).clone());
                known.insert("E".into(), Ty::Errors(fails.clone()));
                "Pipeline"
            }
            Ty::Shared(kind, types) => {
                let names: &[&str] = if *kind == SharedKind::SharedMap { &["K", "V"] } else { &["T"] };
                known.extend(names.iter().map(|n| n.to_string()).zip(types.iter().cloned()));
                kind.name()
            }
            Ty::Bytes => "Bytes",
            Ty::Atomic => "Atomic",
            Ty::File => "File",
            Ty::Task(value, _) | Ty::Sender(value) | Ty::Receiver(value) | Ty::Mutex(value) | Ty::Actor(value) => {
                known.insert("T".into(), (**value).clone());
                match ty {
                    Ty::Task(..) => "Task",
                    Ty::Sender(_) => "Sender",
                    Ty::Mutex(_) => "Mutex",
                    Ty::Actor(_) => "Actor",
                    _ => "Receiver",
                }
            }
            Ty::Entry(key, _) if name == "key" => return Found::Value { ty: (**key).clone(), computed: true },
            Ty::Entry(_, value) if name == "value" => return Found::Value { ty: (**value).clone(), computed: true },
            _ => match self.trait_of(ty, ITERATE) {
                Some(args) => {
                    known.insert("T".into(), args[0].clone());
                    "Iterate"
                }
                None => return Found::Nothing,
            },
        };
        let Some(function) = library(group, name) else { return Found::Nothing };
        if let (true, Ty::List(item)) = (has_attribute(function, "pairs"), ty)
            && let Ty::Tuple(pair) = &**item
            && let [a, b] = &pair[..]
        {
            known.extend([("A".to_string(), a.clone()), ("B".to_string(), b.clone())]);
        }
        Found::Library(function, known)
    }

    fn no_member(&mut self, ty: &Ty, name: &Name) {
        let diag = Diag::new(name.span, format!("`{}` has no `{}`", self.show(ty), name.text));
        if let Ty::Optional(inner) = ty
            && !matches!(self.member(inner, &name.text), Found::Nothing)
        {
            let help = format!("it may be `none`; write `?.{}` or check it first", name.text);
            self.errors.push(diag.help(help));
            return;
        }
        if matches!(ty, Ty::Set(_)) && name.text == "add" {
            self.errors.push(diag.help("write `items += [item]`"));
            return;
        }
        let needs = self.attached.iter().filter(|a| self.has_member(a, &name.text)).find_map(|a| {
            let known = self.matches(a, ty)?;
            let (param, bound) = a.generics.iter().find_map(|(n, bounds)| Some((n, bounds.iter().find(|b| !self.satisfies(&known[n], &fill_bound(b, &known)))?)))?;
            Some(format!("it needs `{param}: {}`, and `{param}` is `{}` here", self.show_bound(bound), self.show(&known[param])))
        });
        if let Some(needs) = needs {
            self.errors.push(diag.help(needs));
            return;
        }
        let mut known: Vec<String> = Vec::new();
        if let Some(id) = ty.id() {
            match &self.types[id].kind {
                TypeKindInfo::Data(fields) => known.extend(fields.iter().map(|f| f.name.clone())),
                TypeKindInfo::Trait(functions) => known.extend(functions.iter().map(|f| f.name.text.clone())),
                TypeKindInfo::Distinct(_) => known.push("value".into()),
                TypeKindInfo::Entity(entity) => {
                    known.push("id".into());
                    known.extend(entity.fields.iter().map(|f| f.name.clone()));
                    known.extend(entity.views.iter().map(|(n, _)| n.clone()));
                }
                TypeKindInfo::Enum(_) | TypeKindInfo::Collection => {}
            }
        }
        for attached in self.attached.iter().filter(|a| self.belongs(a, ty).is_some()) {
            known.extend(attached.computed.iter().map(|c| c.name.text.clone()));
            known.extend(attached.functions.iter().map(|f| self.functions[*f].decl.name.text.clone()));
        }
        let group = library_group(ty);
        for item in &prelude().items {
            if let ItemKind::Trait { name, functions, .. } = &item.kind
                && name.text == group
            {
                known.extend(functions.iter().map(|f| f.name.text.clone()));
            }
        }
        self.errors.push(suggest(diag, &name.text, known.iter().map(String::as_str)));
    }

    /// Checks `a.b`, `a[b]` and `f(a)`, which may follow each other. The second result is true if a `?.`
    /// earlier in the chain may stop it, making the whole chain optional.
    fn chain(&mut self, expr: &Expr, expected: Option<&Ty>) -> (Ty, bool) {
        match &expr.kind {
            ExprKind::Member { object, name, optional } => {
                if let Some(ty) = self.static_member(object, name, None, expected, expr.span) {
                    return (ty, false);
                }
                let (ty, stops) = self.receiver(object, *optional);
                if ty == Ty::Unknown {
                    return (Ty::Unknown, stops);
                }
                let found = self.member(&ty, &name.text);
                self.remember(&ty, &found, &name.text, name.span);
                match &found {
                    Found::Nothing => {
                        self.no_member(&ty, name);
                        return (Ty::Unknown, stops);
                    }
                    Found::Library(function, known) if has_attribute(function, "property") => {
                        if matches!(ty, Ty::Buffer(_)) {
                            self.uses_buffer(object, name.span);
                        }
                        let signature = self.bare_signature(function, true);
                        return (signature.result.fill(known), stops);
                    }
                    Found::Value { computed: true, .. } => self.uses_computed(&ty, &name.text, name.span),
                    _ => {}
                }
                (self.found_value(found, &name.text, name.span), stops)
            }
            ExprKind::Index { object, index } => {
                let (ty, stops) = self.receiver(object, false);
                let is_part = matches!(index.kind, ExprKind::Range { .. });
                let result = match &ty {
                    Ty::List(_) if is_part => {
                        self.expr(index, None);
                        ty.clone()
                    }
                    Ty::Str | Ty::Buffer(_) if is_part => {
                        self.expr(index, None);
                        let help = if ty == Ty::Str { "finding the nth character would mean counting from the start" } else { "take the part from the list before it goes in the buffer" };
                        self.error_help(expr.span, "only a list can be cut with a range", help);
                        Ty::Unknown
                    }
                    Ty::List(element) => {
                        self.separate(|c| c.check(index, &Ty::Int));
                        (**element).clone()
                    }
                    Ty::Buffer(element) => {
                        self.uses_buffer(object, expr.span);
                        self.separate(|c| c.check(index, &Ty::Int));
                        (**element).clone()
                    }
                    ty if let Some((key, value)) = map_parts(ty) => {
                        self.separate(|c| c.check(index, &key));
                        value.optional()
                    }
                    Ty::Unknown => {
                        self.separate(|c| c.expr(index, None));
                        Ty::Unknown
                    }
                    _ => {
                        self.separate(|c| c.expr(index, None));
                        let diag = Diag::new(object.span, format!("`{}` has no elements", self.show(&ty)));
                        self.errors.push(if ty.is_optional() { diag.help("it may be `none`; check it first") } else { diag });
                        Ty::Unknown
                    }
                };
                (result, stops)
            }
            ExprKind::Call { function, types, args } => self.call_expr(function, types, args, expr.span, expected),
            _ => (self.expr(expr, None), false),
        }
    }

    fn remember(&mut self, ty: &Ty, found: &Found<'a>, name: &str, span: Span) {
        if matches!(found, Found::Value { .. }) && name != "id" && self.entity_of(ty).is_some() {
            self.effects[self.body.node].reads.get_or_insert((span, format!("reads `{name}` of an entity")));
        }
        if let Found::Library(function, _) = found {
            self.library.insert(span, function);
        }
        let target = match found {
            Found::TraitFunction(function, _) => Target::Trait(function),
            // The type as its members know it, such as `Page<T>`.
            Found::Function(id, _) if self.functions[*id].owner.is_some() => Target::Attached(self.functions[*id].owner.clone().unwrap()),
            Found::Value { computed: true, .. } => Target::Attached(self.own_member(ty, name).map_or_else(|| ty.clone(), |(i, _)| self.attached[i].ty.clone())),
            _ => return,
        };
        self.targets.insert(span, target);
    }

    fn uses_computed(&mut self, ty: &Ty, name: &str, span: Span) {
        let found = self.own_member(ty, name).and_then(|(i, known)| self.attached[i].computed.iter().find(|c| c.name.text == name).map(|c| (c.node, known)));
        if let Some((node, known)) = found {
            self.tells(&known, Some(node), span);
            self.effects[self.body.node].calls.push((node, span, name.into()));
        }
    }

    /// The value before a `.`, `?.` or `[`.
    fn receiver(&mut self, object: &Expr, optional: bool) -> (Ty, bool) {
        let (ty, stops) = self.keep_private(object, |c| c.chain(object, None));
        self.note_static(object.span, &ty);
        if !optional {
            return (ty, stops);
        }
        if !ty.is_optional() && ty != Ty::Unknown {
            let message = format!("this `{}` is never `none`", self.show(&ty));
            self.error_help(object.span, message, "use `.` instead of `?.`");
        }
        (ty.present().clone(), true)
    }

    /// `Shape.Circle`, `Int.parse` or `fs.read_text`, where the first part is not a value.
    /// Something of a type or module, such as `Shape.Circle` or `fs.open(path)`. `alone` is the type that is expected if
    /// nothing is called.
    fn static_member(&mut self, object: &Expr, name: &Name, call: Option<(&[Type], &[Arg], Option<&Ty>)>, alone: Option<&Ty>, span: Span) -> Option<Ty> {
        let ExprKind::Name(first) = &object.kind else { return None };
        if self.local(first).is_some() {
            return None;
        }
        if let Some((_, group)) = MODULES.iter().find(|(n, _)| n == first) {
            if self.names.functions.contains_key(first) || self.names.constants.contains_key(first) {
                return None;
            }
            if let ("Ui", "start", Some((_, args, _))) = (*group, name.text.as_str(), &call) {
                self.impure(span, "starts a task".into());
                return Some(self.started_task(args, "write a function here, as in `ui.start(load)`", span));
            }
            let Some(function) = library(group, &name.text) else {
                self.quiet_args(call.map_or(&[], |(_, args, _)| args));
                self.error(name.span, format!("`{first}` has no `{}`", name.text));
                return Some(Ty::Unknown);
            };
            if has_attribute(function, "property") {
                // Only `ui.today` changes while a program runs.
                if *group == "Ui" && self.body.view_node != Some(self.body.node) {
                    self.impure(span, format!("reads `{first}.{}`", name.text));
                }
                let ty = self.bare_signature(function, true).result;
                return Some(match call {
                    None => ty,
                    Some((_, args, _)) => {
                        self.quiet_args(args);
                        self.error_help(name.span, format!("`{}` is not a function", name.text), "remove the `()`");
                        Ty::Unknown
                    }
                });
            }
            let Some((types, args, expected)) = call else {
                return Some(self.found_value(Found::Library(function, Known::new()), &name.text, name.span));
            };
            if has_attribute(function, "io") {
                self.impure(span, format!("uses `{first}.{}`", name.text));
            }
            let signature = self.bare_signature(function, true);
            let ty = self.call(signature, Known::new(), types, args, span, expected);
            if *group == "Ui" && name.text == "run" {
                self.check_window(args);
                self.has_window = true;
            }
            self.notes.insert(name.span, ty.clone());
            return Some(ty);
        }
        if let Some(Some(id)) = self.names.types.get(first).copied()
            && self.entity(id).is_some_and(|e| e.is_store)
        {
            self.note_type(object.span, &Ty::Named(id));
            let (params, fails) = match name.text.as_str() {
                "open" => {
                    let path = ParamInfo { name: "path".into(), ty: Ty::Str, has_default: false };
                    self.impure(span, format!("opens `{first}`"));
                    self.opened.insert(id);
                    if let Err(problem) = saved_types(&self.types, id) {
                        self.error_help(name.span, problem, format!("change that, or use `{first}.in_memory()`"));
                    }
                    (vec![path], vec![Ty::Named(self.names.types["IoError"].expect("a built-in type"))])
                }
                "in_memory" => (Vec::new(), Vec::new()),
                _ => {
                    self.quiet_args(call.map_or(&[], |(_, args, _)| args));
                    let help = format!("write `{first}.open(path)` or `{first}.in_memory()`");
                    self.error_help(name.span, format!("the store `{first}` has no `{}`", name.text), help);
                    return Some(Ty::Unknown);
                }
            };
            let Some((_, args, _)) = call else {
                self.error_help(span, format!("`{}` must be called", name.text), "add `()`");
                return Some(Ty::Unknown);
            };
            let (result, name) = (Ty::Named(id), name.text.clone());
            let signature = Signature { name, generics: Vec::new(), params, result, fails, passes_errors: false };
            return Some(self.call(signature, Known::new(), &[], args, span, None));
        }
        if matches!(first.as_str(), "Duration" | "Instant") && !self.names.types.contains_key(first) {
            return Some(self.time_member(first == "Instant", name, call.map(|(types, args, _)| (types, args)), span));
        }
        if first == "Date" && name.text == "today" && call.is_some() {
            self.impure(span, "reads the clock".into());
            return Some(Ty::Date);
        }
        let ty = match first.as_str() {
            "Int" => Ty::Int,
            "Float" => Ty::Float,
            "Decimal" => Ty::Decimal,
            "Date" => Ty::Date,
            _ => match SIZED.iter().find(|(n, ..)| n == first) {
                Some((sized, ..)) => Ty::Sized(sized),
                None => Ty::Named(self.names.types.get(first).copied().flatten()?),
            },
        };
        if ty.is_number() || ty == Ty::Date {
            let signature = |param: Ty| Signature {
                name: name.text.clone(),
                generics: Vec::new(),
                params: vec![ParamInfo { name: "value".into(), ty: param, has_default: false }],
                result: ty.clone().optional(),
                fails: Vec::new(),
                passes_errors: false,
            };
            return Some(match (name.text.as_str(), call) {
                ("min" | "max", None) if ty.is_whole() => ty,
                ("parse", Some((types, args, _))) => self.call(signature(Ty::Str), Known::new(), types, args, span, None),
                ("from", Some((types, args, _))) if ty.is_whole() => {
                    self.call(signature(Ty::Int), Known::new(), types, args, span, None)
                }
                _ => {
                    self.quiet_args(call.map_or(&[], |(_, args, _)| args));
                    self.error(name.span, format!("`{first}` has no `{}`", name.text));
                    Ty::Unknown
                }
            });
        }
        if !ty.id().is_some_and(|id| matches!(self.types[id].kind, TypeKindInfo::Enum(_))) {
            self.quiet_args(call.map_or(&[], |(_, args, _)| args));
            self.error_help(name.span, format!("the type `{first}` has no `{}`", name.text), "a member belongs to a value, not to its type");
            return Some(Ty::Unknown);
        }
        let expected = call.and_then(|(.., expected)| expected).or(alone);
        let args = call.map_or(&[][..], |(_, args, _)| args);
        self.note_type(object.span, &ty);
        Some(match self.variant(&ty, name) {
            Some((i, _)) if ty.id().is_some_and(|id| !self.types[id].generics.is_empty()) => {
                self.separate(|c| c.make_generic(&format!("{first}.{}", name.text), ty.id().unwrap(), Some(i), &[], args, span, expected))
            }
            Some((_, fields)) => {
                self.separate(|c| c.build(&name.text, fields, args, span));
                ty
            }
            None => {
                self.quiet_args(args);
                Ty::Unknown
            }
        })
    }

    /// `Duration.seconds(5)`, `Instant.now()` or `Instant.parse(text)`
    fn time_member(&mut self, is_instant: bool, name: &Name, call: Option<(&[Type], &[Arg])>, span: Span) -> Ty {
        let own = if is_instant { Ty::Instant } else { Ty::Duration };
        let (params, result) = match name.text.as_str() {
            "now" if is_instant => {
                self.impure(span, "reads the clock".into());
                (Vec::new(), own)
            }
            "parse" if is_instant => (vec![("value", Ty::Str)], own.optional()),
            unit if !is_instant && crate::time::UNITS.iter().any(|(n, _)| *n == unit) => (vec![("count", Ty::Int)], own),
            _ => {
                self.quiet_args(call.map_or(&[], |(_, args)| args));
                let help = if is_instant { "write `Instant.now()`" } else { "write something like `Duration.seconds(5)`" };
                self.error_help(name.span, format!("`{}` has no `{}`", self.show(&own), name.text), help);
                return Ty::Unknown;
            }
        };
        let Some((types, args)) = call else {
            self.error_help(span, format!("`{}` must be called", name.text), "add `()`");
            return Ty::Unknown;
        };
        let params = params.into_iter().map(|(name, ty)| ParamInfo { name: name.into(), ty, has_default: false }).collect();
        let signature = Signature { name: name.text.clone(), generics: Vec::new(), params, result, fails: Vec::new(), passes_errors: false };
        self.call(signature, Known::new(), types, args, span, None)
    }

    /// `embed("icon.png")` or `embed_text("help.txt")`
    fn embed(&mut self, name: &str, args: &[Arg], span: Span) -> Ty {
        let ty = if name == "embed" { Ty::Bytes } else { Ty::Str };
        let path = match args {
            [Arg { label: None, value: Expr { kind: ExprKind::Str(parts), .. } }] => match &parts[..] {
                [StrPart::Text(path)] => Some(path),
                _ => None,
            },
            _ => None,
        };
        let Some(path) = path else {
            self.quiet_args(args);
            self.error_help(span, format!("`{name}` needs the path of a file, written out"), format!("write something like `{name}(\"help.txt\")`"));
            return ty;
        };
        if !self.in_const {
            self.error_help(span, format!("`{name}` works only in a module constant"), format!("write `const {} FILE = {name}(\"{path}\")` outside any function, and use that", self.show(&ty)));
            return ty;
        }
        self.embeds.insert(span);
        match self.files.and_then(|s| s.files.get(path)) {
            Some(Ok(bytes)) if name == "embed_text" && std::str::from_utf8(bytes).is_err() => self.error_help(span, format!("`{path}` is not text in UTF-8"), "use `embed` for its bytes"),
            Some(Ok(_)) => {}
            Some(Err(problem)) => self.error(span, format!("cannot embed `{path}`: {problem}")),
            None => self.error_help(span, format!("cannot embed `{path}` here"), "`embed` cannot be inside a block; give it a constant of its own"),
        }
        ty
    }

    fn call_expr(&mut self, function: &Expr, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> (Ty, bool) {
        match &function.kind {
            ExprKind::Name(name) if matches!(name.as_str(), "embed" | "embed_text") && self.local(name).is_none() && !self.names.functions.contains_key(name) && !self.takes(name, args.len()) => {
                return (self.embed(name, args, span), false);
            }
            ExprKind::Name(name) if self.local(name).is_none() => {
                let older = self.older_type(name, types, expected);
                if matches!(name.as_str(), "Duration" | "Instant") && !self.names.types.contains_key(name) {
                    self.quiet_args(args);
                    let help = if name == "Duration" { "write something like `Duration.seconds(5)`" } else { "write `Instant.now()` or `Instant.parse(text)`" };
                    self.error_help(function.span, format!("`{name}` is not made this way"), help);
                    return (Ty::Unknown, false);
                }
                if let Some(kind @ (SharedKind::Limit | SharedKind::SharedMap)) = SharedKind::named(name)
                    && !self.names.types.contains_key(name)
                {
                    return (self.make_shared_kind(kind, types, args, span, expected), false);
                }
                if older.is_some() || self.names.types.contains_key(name) || self.is_builtin_type(name) {
                    if name == "Buffer" {
                        return (self.make_buffer(types, args, span, expected), false);
                    }
                    if name == "Mutex" || name == "Atomic" {
                        return (self.make_shared(name, types, args, span, expected), false);
                    }
                    return (self.make_value(name, types, args, function.span, span, expected), false);
                }
                // Inside `Order compare(T other)`, `compare(a, b)` is the library's function, which takes two values.
                let is_global = library("Global", name).is_some_and(|f| f.params.len() == args.len()) && !self.takes(name, args.len()) && !self.names.functions.contains_key(name);
                if !is_global
                    && !self.names.constants.contains_key(name)
                    && !self.names.functions.contains_key(name)
                    && let Some(own) = self.own_library(name, function.span)
                {
                    return self.call_expr(&own, types, args, span, expected);
                }
                let found = match self.body.this.clone().filter(|_| !is_global).map(|this| self.member(&this, name)) {
                    Some(found @ (Found::Function(..) | Found::TraitFunction(..))) => found,
                    Some(Found::Value { .. }) => Found::Nothing,
                    _ => match self.names.functions.get(name) {
                        Some(&id) => {
                            self.globals.insert(function.span, Global::Function(id));
                            Found::Function(id, Known::new())
                        }
                        None => library("Global", name).map_or(Found::Nothing, |f| Found::Library(f, Known::new())),
                    },
                };
                if !matches!(found, Found::Nothing) {
                    if let Some(this) = self.body.this.clone().filter(|_| !is_global) {
                        if !matches!(self.member(&this, name), Found::Nothing | Found::Library(..)) {
                            self.uses_self(function.span);
                        }
                        self.remember(&this, &found, name, function.span);
                    }
                    if let (Found::Library(..), "race" | "first_success") = (&found, name.as_str()) {
                        return (self.race_call(name, args, span, expected), false);
                    }
                    let ty = self.call_found(found, name, types, args, span, expected);
                    self.check_channel(&ty, span);
                    return (ty, false);
                }
            }
            ExprKind::Member { object, name, optional } => {
                if let ExprKind::Name(first) = &object.kind
                    && let Some(index) = self.local(first)
                    && self.body.locals[index].ty == Ty::Scope
                {
                    return (self.scope_call(index, name, args, span), false);
                }
                if let Some(ty) = self.static_member(object, name, Some((types, args, expected)), None, span) {
                    return (ty, false);
                }
                if let Some(ty) = self.table_call(object, name, args, span) {
                    return (ty, false);
                }
                let (ty, stops) = self.receiver(object, *optional);
                if name.text == "saved" && self.entity_of(&ty).is_some_and(|e| e.is_store) {
                    self.impure(span, "waits for the disk".into());
                    let fails = vec![Ty::Named(self.names.types["IoError"].expect("a built-in type"))];
                    let signature = Signature { name: "saved".into(), generics: Vec::new(), params: Vec::new(), result: Ty::Void, fails, passes_errors: false };
                    return (self.call(signature, Known::new(), &[], args, span, None), stops);
                }
                if ty == Ty::Unknown {
                    self.quiet_args(args);
                    self.raise(&[Ty::Unknown], span);
                    return (Ty::Unknown, stops);
                }
                if let ("join", Ty::Task(result, fails)) = (name.text.as_str(), &ty) {
                    self.library.extend(library("Task", "join").map(|function| (name.span, function)));
                    self.impure(span, "waits for another task".into());
                    let signature = Signature { name: "join".into(), generics: Vec::new(), params: Vec::new(), result: (**result).clone(), fails: fails.clone(), passes_errors: false };
                    return (self.call(signature, Known::new(), &[], args, span, None), stops);
                }
                if ty.is_optional() && matches!(name.text.as_str(), "map" | "filter") {
                    return (self.optional_call(&ty, name, args, span), stops);
                }
                if let (Ty::Func { .. }, "then" | "partial") = (&ty, name.text.as_str()) {
                    return (self.join_functions(&ty, &name.text, args, span), stops);
                }
                let found = self.member(&ty, &name.text);
                self.remember(&ty, &found, &name.text, name.span);
                if let Found::Library(function, _) = &found
                    && library("Iterate", &name.text).is_some_and(|f| std::ptr::eq(f, *function))
                    && !has_attribute(function, "lazy")
                {
                    self.goes_over(object, &ty, name.span);
                }
                if matches!(ty, Ty::Buffer(_)) {
                    self.uses_buffer(object, name.span);
                    if !matches!(found, Found::Library(..)) {
                        // The program's own function gets the buffer itself.
                        self.expr(object, None);
                    }
                }
                match &found {
                    Found::Nothing => {
                        self.quiet_args(args);
                        self.no_member(&ty, name);
                        self.raise(&[Ty::Unknown], span);
                        return (Ty::Unknown, stops);
                    }
                    Found::Value { ty, .. } => {
                        let ty = ty.clone();
                        if self.holds_function(&ty, &mut Vec::new()) {
                            self.impure(span, format!("calls the function in `{}`, which may do anything", name.text));
                        }
                        return (self.call_value(&ty, args, span, name.span), stops);
                    }
                    Found::Library(function, _) if has_attribute(function, "property") => {
                        self.error_help(name.span, format!("`{}` is not a function", name.text), "remove the `()`");
                        return (Ty::Unknown, stops);
                    }
                    Found::Library(function, _) => {
                        let element = if let Ty::List(element) = &ty { element.present().clone() } else { Ty::Unknown };
                        let wrong = (has_attribute(function, "number") && !self.is_numeric(&element) && element != Ty::Unknown)
                            || (has_attribute(function, "strings") && !matches!(element, Ty::Str | Ty::Unknown))
                            || (has_attribute(function, "combine") && !self.satisfies(&element, &Bound::Trait(COMBINE, vec![element.clone()])))
                            || (has_attribute(function, "ordered") && !self.satisfies(&element, &Bound::Ord))
                            || (has_attribute(function, "lists") && !matches!(element, Ty::List(_) | Ty::Unknown))
                            || (has_attribute(function, "pairs") && !matches!(&element, Ty::Tuple(pair) if pair.len() == 2) && element != Ty::Unknown)
                            || (has_attribute(function, "hash") && !self.satisfies(&element, &Bound::Hash));
                        if let ("get", Ty::Generic(RESULT, parts)) = (name.text.as_str(), &ty)
                            && !self.can_be_error(&parts[1])
                        {
                            let message = format!("`get` would fail with `{}`, which cannot be an error", self.show(&parts[1]));
                            self.error_help(name.span, message, "use `match`, or `map_error` to make one error of it");
                            self.raise(&[Ty::Unknown], span);
                            return (Ty::Unknown, stops);
                        }
                        if wrong {
                            let message = format!("`{}` does not work on `{}`", name.text, self.show(&ty));
                            self.error(name.span, message);
                            return (Ty::Unknown, stops);
                        }
                    }
                    _ => {}
                }
                let is_library = matches!(found, Found::Library(..));
                let ty = self.call_found(found, &name.text, types, args, span, expected);
                if is_library {
                    if library("List", &name.text).is_some_and(|f| has_attribute(f, "number")) {
                        self.asks(&ty, span);
                    }
                    self.notes.insert(name.span, ty.clone());
                }
                return (ty, stops);
            }
            _ => {}
        }
        let ty = self.expr(function, None);
        (self.call_value(&ty, args, span, function.span), false)
    }

    /// Checks what `ui.run` shows.
    fn check_window(&mut self, args: &[Arg]) {
        let Some(shown) = args.iter().enumerate().find(|(i, a)| a.label.as_ref().map_or(*i == 1, |l| l.text == "shown")) else {
            return;
        };
        let value = &shown.1.value;
        match self.silent(value) {
            Ty::Unknown => {}
            ty if self.entity_of(&ty).is_some() && self.has_main_view(ty.id().unwrap()) => {}
            ty if self.entity_of(&ty).is_some() => {
                let message = format!("`{}` has no view to show", self.show(&ty));
                self.error_help(value.span, message, "add `view { ... }` to it");
            }
            ty => {
                let message = format!("a window shows an entity, and this is `{}`", self.show(&ty));
                self.error_help(value.span, message, "pass an entity that has a `view { ... }`");
            }
        }
    }

    /// `customers.add(...)` and `customers.remove(...)`
    fn table_call(&mut self, object: &Expr, name: &Name, args: &[Arg], span: Span) -> Option<Ty> {
        if name.text != "add" && name.text != "remove" {
            return None;
        }
        let (store, table) = match &object.kind {
            ExprKind::Name(table) if self.local(table).is_none() => (self.body.this.clone()?, table),
            ExprKind::Member { object, name, .. } => (self.silent(object), &name.text),
            _ => return None,
        };
        let Ty::Named(store_id) = store else { return None };
        let held = self.entity(store_id)?.tables.iter().find(|(n, _)| n == table)?.1.clone();
        if self.body.this != Some(Ty::Named(store_id)) || !self.body.in_action {
            self.quiet_args(args);
            let store_name = self.types[store_id].name.clone();
            let help = format!("make this an action of `{store_name}`, and keep it out of closures");
            self.error_help(name.span, format!("a table changes only in an action of `{store_name}`"), help);
            self.raise(&[Ty::Unknown], span);
            return Some(Ty::Unknown);
        }
        self.changes(span, format!("changes `{table}`"));
        self.targets.insert(name.span, Target::Table);
        let removes = name.text == "remove";
        let still_used = Ty::Named(self.names.types["StillReferenced"].expect("a built-in type"));
        let signature = Signature {
            name: name.text.clone(),
            generics: Vec::new(),
            params: vec![ParamInfo { name: "item".into(), ty: held.clone(), has_default: false }],
            result: if removes { Ty::Void } else { held },
            fails: if removes { vec![still_used] } else { Vec::new() },
            passes_errors: false,
        };
        let ty = self.call(signature, Known::new(), &[], args, span, None);
        self.body.last_action = Some(span);
        Some(ty)
    }

    /// Calls something that is a value of a function type.
    fn call_value(&mut self, ty: &Ty, args: &[Arg], span: Span, at: Span) -> Ty {
        let Ty::Func { params, result, fails, .. } = ty else {
            self.quiet_args(args);
            self.raise(&[Ty::Unknown], span);
            if *ty != Ty::Unknown {
                let message = format!("this is `{}`, not a function", self.show(ty));
                self.error(at, message);
            }
            return Ty::Unknown;
        };
        let params = params.iter().map(|ty| ParamInfo { name: String::new(), ty: ty.clone(), has_default: false }).collect();
        let (result, fails) = ((**result).clone(), fails.clone());
        let signature = Signature { name: "this function".into(), generics: Vec::new(), params, result, fails, passes_errors: false };
        self.call(signature, Known::new(), &[], args, span, None)
    }

    /// `text.map(t => t.length)` or `text.filter(t => t != "")`, where `text` may be `none`.
    fn optional_call(&mut self, ty: &Ty, name: &Name, args: &[Arg], span: Span) -> Ty {
        self.optionals.insert(name.span);
        let [Arg { label: None, value }] = args else {
            self.quiet_args(args);
            self.error(span, format!("`{}` takes 1 value", name.text));
            return Ty::Unknown;
        };
        let keeps = name.text == "filter";
        let result = if keeps { Ty::Bool } else { Ty::Param("?U".into()) };
        let wanted = Ty::Func { pure: false, sendable: false, params: vec![ty.present().clone()], result: Box::new(result), fails: Vec::new() };
        let found = self.separate(|c| c.expr(value, Some(&wanted)));
        let Ty::Func { params, result, fails, .. } = &found else {
            if found != Ty::Unknown {
                let message = format!("`{}` needs a function, and this is `{}`", name.text, self.show(&found));
                self.error(value.span, message);
            }
            return Ty::Unknown;
        };
        self.raise(fails, span);
        if params.len() != 1 || !self.fits(ty.present(), &params[0]) {
            if !params.iter().any(Ty::is_unknown) {
                let message = format!("`{}` needs a function that takes `{}`, and this is `{}`", name.text, self.show(ty.present()), self.show(&found));
                self.error_help(value.span, message, "on an optional, it works with the value itself");
            }
            return Ty::Unknown;
        }
        match &**result {
            Ty::Unknown => Ty::Unknown,
            Ty::Void => {
                self.error_help(value.span, format!("`{}` needs a function that gives something", name.text), "use `if var!` to do something with the value");
                Ty::Unknown
            }
            result if keeps => {
                if !self.fits(result, &Ty::Bool) {
                    self.mismatch(result, &Ty::Bool, value.span);
                }
                ty.clone()
            }
            Ty::Never | Ty::None => {
                self.error(value.span, "the result of this function is not clear");
                Ty::Unknown
            }
            result => result.present().clone().optional(),
        }
    }

    /// `f.then(g)` or `f.partial(value)`
    fn join_functions(&mut self, f: &Ty, name: &str, args: &[Arg], span: Span) -> Ty {
        let Ty::Func { pure, sendable, params, result, fails } = f else { return Ty::Unknown };
        let [Arg { label: None, value }] = args else {
            self.quiet_args(args);
            self.error(span, format!("`{name}` takes 1 value"));
            return Ty::Unknown;
        };
        if name == "partial" {
            let Some((first, rest)) = params.split_first() else {
                self.quiet_args(args);
                self.error(span, "this function takes no values, so there is none to fill in");
                return Ty::Unknown;
            };
            self.separate(|c| c.check(value, first));
            let sendable = *sendable && self.satisfies(first, &Bound::Sendable);
            return Ty::Func { pure: *pure, sendable, params: rest.to_vec(), result: result.clone(), fails: fails.clone() };
        }
        // After a function without a result, the next one takes nothing.
        let given = if **result == Ty::Void { Vec::new() } else { vec![(**result).clone()] };
        let guide = Ty::Func { pure: false, sendable: false, params: given.clone(), result: Box::new(Ty::Param("?U".into())), fails: Vec::new() };
        let next = self.separate(|c| c.expr(value, Some(&guide)));
        let Ty::Func { pure: pure_too, sendable: also, params: takes, result: last, fails: more } = &next else {
            if next != Ty::Unknown {
                let message = format!("`then` needs a function, and this is `{}`", self.show(&next));
                self.error(value.span, message);
            }
            return Ty::Unknown;
        };
        if takes.len() != given.len() || !given.iter().zip(takes).all(|(a, b)| self.fits(a, b)) {
            let takes = if takes.is_empty() { "nothing".into() } else { format!("`{}`", self.show_all(takes)) };
            let message = format!("this function takes {takes}, but the one before gives `{}`", self.show(result));
            self.error(value.span, message);
            return Ty::Unknown;
        }
        let fails = fill_errors(&[&fails[..], &more[..]].concat(), &Known::new());
        Ty::Func { pure: *pure && *pure_too, sendable: *sendable && *also, params: params.clone(), result: last.clone(), fails }
    }

    fn call_found(&mut self, found: Found<'a>, name: &str, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let (signature, known) = match found {
            Found::Function(id, known) => {
                self.calls(id, span);
                let is_action = self.functions[id].action.is_some();
                let signature = self.signature(id, span);
                self.called = Some(self.functions[id].node);
                let ty = self.call(signature, known, types, args, span, expected);
                if is_action {
                    self.body.last_action = Some(span);
                }
                return ty;
            }
            Found::TraitFunction(function, known) => {
                self.unknown_effects(function, span);
                (self.trait_function(function), known)
            }
            Found::Library(function, known) => {
                if has_attribute(function, "io") {
                    self.impure(span, format!("uses `{name}`"));
                }
                if name == "tell" {
                    return self.tell_call(function, known, args, span);
                }
                if has_attribute(function, "parallel") || has_attribute(function, "stage") {
                    return self.pipeline_call(function, known, types, args, span, expected);
                }
                let signature = self.bare_signature(function, true);
                if name == "validate" {
                    let ty = self.call(signature, known, types, args, span, expected);
                    if let Ty::Generic(_, parts) = &ty
                        && let Ty::List(error) = &parts[1]
                        && matches!(&**error, Ty::Errors(all) if all.len() > 1)
                    {
                        let message = format!("`validate` makes a list of errors, and these are `{}`", self.show(error));
                        self.error_help(span, message, "a list holds one type; gather them in an enum");
                        return Ty::Unknown;
                    }
                    return ty;
                }
                if has_attribute(function, "numeric") {
                    let ty = self.call(signature, known, types, args, span, expected);
                    if !self.is_numeric(&ty) && !ty.is_unknown() {
                        let message = format!("`{name}` works on numbers, and this is `{}`", self.show(&ty));
                        self.error(span, message);
                        return Ty::Unknown;
                    }
                    return ty;
                }
                (signature, known)
            }
            Found::Value { .. } | Found::Nothing => return Ty::Unknown,
        };
        self.call(signature, known, types, args, span, expected)
    }

    /// `Config(...)` or `UserId(5)`
    /// A value of `data` with rules may not come to be, unless it is made of constants. Those are checked before the program runs.
    fn keeps_rules(&mut self, id: usize, name: &str, at: Span, types: &[Type], args: &[Arg], span: Span) {
        let Some(header) = self.ruled_headers.get(&id).copied() else { return };
        let has_defaults = args.len() < header.len();
        let is_certain = args.iter().all(|a| self.is_certain(&a.value, true)) && (!has_defaults || header.iter().filter_map(|p| p.default.as_ref()).all(|e| self.is_certain(e, false)));
        if !is_certain {
            return self.raise(&[self.rule_broken()], span);
        }
        if !self.certain.iter().any(|e| e.span == span) {
            let function = Box::new(Expr { kind: ExprKind::Name(name.into()), span: at });
            self.certain.push(Expr { kind: ExprKind::Call { function, types: types.to_vec(), args: args.to_vec() }, span });
        }
    }

    fn rule_broken(&self) -> Ty {
        Ty::Named(self.names.types["RuleBroken"].expect("a built-in type"))
    }

    /// Whether an expression has the same value each time, and is made of literals and constants. `names` allows names.
    fn is_certain(&self, expr: &Expr, names: bool) -> bool {
        let all = |args: &[Arg]| args.iter().all(|a| self.is_certain(&a.value, names));
        let is_type = |name: &str| names && self.local(name).is_none() && (name == "Date" || matches!(self.names.types.get(name), Some(Some(id)) if matches!(self.types[*id].kind, TypeKindInfo::Data(_) | TypeKindInfo::Distinct(_) | TypeKindInfo::Enum(_))));
        match &expr.kind {
            // What a type parameter stands for is known only in the call.
            ExprKind::Int(_) | ExprKind::Float(_) => !matches!(self.notes.get(&expr.span), Some(Ty::Param(_))),
            ExprKind::Char(_) | ExprKind::Bool(_) | ExprKind::None | ExprKind::Variant(_) => true,
            ExprKind::Str(parts) => parts.iter().all(|p| matches!(p, StrPart::Text(_))),
            ExprKind::List(items) | ExprKind::Tuple(items) => items.iter().all(|e| self.is_certain(e, names)),
            ExprKind::Map(entries) => entries.iter().all(|(k, v)| self.is_certain(k, names) && self.is_certain(v, names)),
            ExprKind::Unary { value, .. } => self.is_certain(value, names),
            ExprKind::Binary { left, right, .. } => self.is_certain(left, names) && self.is_certain(right, names),
            ExprKind::Name(name) => names && self.local(name).is_none() && matches!(self.globals.get(&expr.span), Some(Global::Constant(_))),
            ExprKind::Call { function, args, .. } => match &function.kind {
                ExprKind::Variant(_) => all(args),
                ExprKind::Name(name) => is_type(name) && all(args),
                ExprKind::Member { object, .. } => matches!(&object.kind, ExprKind::Name(name) if is_type(name)) && all(args),
                _ => false,
            },
            ExprKind::Member { object, .. } => matches!(&object.kind, ExprKind::Name(name) if is_type(name)),
            _ => false,
        }
    }

    fn make_value(&mut self, name: &str, types: &[Type], args: &[Arg], at: Span, span: Span, expected: Option<&Ty>) -> Ty {
        if name == "Date" {
            let part = |name: &str| ParamInfo { name: name.into(), ty: Ty::Int, has_default: false };
            self.separate(|c| c.build("Date", vec![part("year"), part("month"), part("day")], args, span));
            let numbers: Vec<u32> = args.iter().filter_map(|a| match &a.value.kind {
                ExprKind::Int(text) if a.label.is_none() => text.parse().ok(),
                _ => None,
            }).collect();
            if let [year, month, day] = numbers[..]
                && !is_real_date(year, month, day)
            {
                self.error(span, "there is no such date");
            }
            return Ty::Date;
        }
        let older = self.older_type(name, types, expected);
        let types = if older.is_some() { &[] } else { types };
        let Some(Some(id)) = older.map(Some).or(self.names.types.get(name).copied()) else {
            self.quiet_args(args);
            self.raise(&[Ty::Unknown], span);
            if self.is_builtin_type(name) {
                let help = match name {
                    "Map" => "write `[:]`",
                    "Set" => "write `[1, 2]` where a set is expected, or use `.to_set()` on a list",
                    "Task" => "start one in a `scope`, with `spawn`",
                    "Sender" | "Receiver" => "write `var! (sender, receiver) = channel<Int>(capacity: 16)`",
                    "Scope" => "write `scope s { ... }`",
                    "File" => "open one with `fs.open`, `fs.create` or `fs.append`",
                    "Bytes" => "read them from a file with `fs.read_bytes`",
                    _ => "write the value itself, or use `parse`",
                };
                self.error_help(at, format!("`{name}` is not made this way"), help);
            }
            return Ty::Unknown;
        };
        self.note_type(at, &Ty::Named(id));
        if !self.types[id].generics.is_empty() && matches!(self.types[id].kind, TypeKindInfo::Data(_) | TypeKindInfo::Entity(_)) {
            let made = self.make_generic(name, id, None, types, args, span, expected);
            if let Some(entity) = self.entity_of(&made) {
                let (blocked, has_table) = (entity.needs_action(&made) && !self.body.in_action, entity.in_tables.contains(&made));
                if blocked {
                    let help = format!("`{name}` {}", self.why_action(id));
                    self.error_help(at, format!("`{name}` can only be created in an action"), help);
                }
                if has_table {
                    self.for_tables.insert(span);
                }
            }
            self.keeps_rules(id, name, at, types, args, span);
            return made;
        }
        if !types.is_empty() && !matches!(self.types[id].kind, TypeKindInfo::Collection) {
            self.error(at, format!("`{name}` does not take types in `< >`"));
        }
        let fields = match &self.types[id].kind {
            TypeKindInfo::Data(fields) => fields.clone(),
            TypeKindInfo::Entity(entity) if entity.is_store => {
                self.quiet_args(args);
                let help = format!("write `{name}.open(path)` or `{name}.in_memory()`");
                self.error_help(at, format!("the store `{name}` is not made this way"), help);
                return Ty::Named(id);
            }
            TypeKindInfo::Entity(entity) => {
                let (header, blocked) = (entity.header.clone(), entity.needs_action(&Ty::Named(id)) && !self.body.in_action);
                if !entity.in_tables.is_empty() {
                    self.for_tables.insert(span);
                }
                if blocked {
                    let help = format!("`{name}` {}", self.why_action(id));
                    self.error_help(at, format!("`{name}` can only be created in an action"), help);
                }
                header
            }
            TypeKindInfo::Distinct(base) => {
                vec![ParamInfo { name: "value".into(), ty: base.clone(), has_default: false }]
            }
            TypeKindInfo::Enum(all) => {
                let help = format!("choose a variant, as in `{name}.{}`", all.first().map_or("", |(n, _)| n));
                self.quiet_args(args);
                self.error_help(at, format!("`{name}` is an enum"), help);
                return Ty::Named(id);
            }
            TypeKindInfo::Collection => return self.make_collection(id, types, args, span, expected),
            TypeKindInfo::Trait(_) => {
                self.quiet_args(args);
                self.error(at, format!("`{name}` is a trait, so it has no values of its own"));
                return Ty::Unknown;
            }
        };
        self.separate(|c| c.build(name, fields, args, span));
        self.keeps_rules(id, name, at, types, args, span);
        Ty::Named(id)
    }

    /// `SortedMap(map)`, `Deque(list)` and so on. Without a value, it is empty.
    fn make_collection(&mut self, id: usize, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let info = &self.types[id];
        let (name, generics) = (info.name.clone(), info.generics.clone());
        let result = self.whole_type(id);
        let mut known = Known::new();
        if let Some(Ty::Generic(other, stands_for)) = expected.map(Ty::present)
            && *other == id
            && types.is_empty()
        {
            known = self.types[id].known(stands_for);
            known.retain(|_, ty| !is_open(ty) && !ty.is_unknown());
        }
        let param = |n: &str| Box::new(Ty::Param(n.into()));
        if id == GRID {
            let part = |name: &str, ty: Ty| ParamInfo { name: name.into(), ty, has_default: false };
            let params = vec![part("rows", Ty::Int), part("columns", Ty::Int), part("item", *param("T"))];
            let signature = Signature { name, generics, params, result, fails: Vec::new(), passes_errors: false };
            return self.call(signature, known, types, args, span, None);
        }
        let from = match args {
            _ if id == MULTI_MAP => Ty::Map(param("K"), Box::new(Ty::List(param("V")))),
            _ if id == BIT_SET => Ty::List(Box::new(Ty::Int)),
            _ if map_parts(&result).is_some() => Ty::Map(param("K"), param("V")),
            // A set will do too. Names and calls mean the same wherever they are, so their type can be looked up first.
            [arg] if matches!(arg.value.kind, ExprKind::Name(_) | ExprKind::Call { .. } | ExprKind::Member { .. }) && matches!(self.peek(&arg.value), Ty::Set(_)) => Ty::Set(param("T")),
            _ => Ty::List(param("T")),
        };
        let params = vec![ParamInfo { name: "items".into(), ty: from, has_default: true }];
        let signature = Signature { name, generics, params, result, fails: Vec::new(), passes_errors: false };
        self.call(signature, known, types, args, span, None)
    }

    /// In an upgrade step: the type of an older version that `Page<Int>`, or just `Page`, stands for.
    fn older_type(&self, name: &str, types: &[Type], expected: Option<&Ty>) -> Option<usize> {
        if !types.is_empty() {
            return self.names.types.get(&named_text(name, types)).copied().flatten();
        }
        let id = expected?.present().id()?;
        let info = &self.types[id];
        (info.version.is_some() && info.name.strip_prefix(name).is_some_and(|rest| rest.starts_with('<'))).then_some(id)
    }

    /// Checks a call and returns its result. `known` holds type parameters already worked out.
    fn call(&mut self, signature: Signature, known: Known, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        let called = self.called.take();
        let mut known = known;
        let ty = self.call_inner(signature, &mut known, types, args, span, expected);
        self.tells(&known, called, span);
        ty
    }

    fn call_inner(&mut self, signature: Signature, known: &mut Known, types: &[Type], args: &[Arg], span: Span, expected: Option<&Ty>) -> Ty {
        if !types.is_empty() {
            // What closures fail with is always clear, so those types can be left out.
            let chosen: Vec<_> = signature.generics.iter().filter(|g| types.len() == signature.generics.len() || !g.1.contains(&Bound::Error)).collect();
            if types.len() == chosen.len() {
                for (written, (name, _)) in types.iter().zip(chosen) {
                    let ty = self.element(written, "a type parameter");
                    known.insert(name.clone(), ty);
                }
            } else {
                let message = format!("`{}` takes {}", signature.name, count(signature.generics.len(), "type parameter"));
                self.error(span, message);
            }
        }
        // Match arguments to parameters.
        let mut chosen: Vec<Option<&Expr>> = vec![None; signature.params.len()];
        for (i, arg) in args.iter().enumerate() {
            let index = match &arg.label {
                Some(label) => signature.params.iter().position(|p| p.name == label.text),
                None => (i < signature.params.len()).then_some(i),
            };
            match index {
                Some(index) if chosen[index].is_none() => chosen[index] = Some(&arg.value),
                Some(index) => {
                    self.error(arg.value.span, format!("`{}` is given twice", signature.params[index].name));
                }
                None => {
                    self.separate(|c| c.expr(&arg.value, None));
                    match &arg.label {
                        Some(label) => {
                            let diag = Diag::new(label.span, format!("`{}` has no parameter `{}`", signature.name, label.text));
                            let names = signature.params.iter().map(|p| p.name.as_str());
                            self.errors.push(suggest(diag, &label.text, names));
                        }
                        None => {
                            let message = format!("`{}` takes {}", signature.name, count(signature.params.len(), "value"));
                            self.error(arg.value.span, message);
                        }
                    }
                }
            }
        }
        let missing: Vec<String> = signature
            .params
            .iter()
            .zip(&chosen)
            .filter(|(p, c)| c.is_none() && !p.has_default)
            .map(|(p, _)| if p.name.is_empty() { "a value".into() } else { format!("`{} {}`", self.show(&p.ty.fill(known)), p.name) })
            .collect();
        if !missing.is_empty() {
            self.error(span, format!("`{}` still needs {}", signature.name, missing.join(", ")));
        }
        // The errors of every closure that is passed in count together.
        let errors: Vec<String> = signature.generics.iter().filter(|(n, b)| b.contains(&Bound::Error) && !known.contains_key(n)).map(|(n, _)| n.clone()).collect();
        self.settle_literals(&signature, &chosen, known, expected);
        // Closures come last, because the other arguments may settle their parameter types.
        let mut fails: Vec<Ty> = Vec::new();
        // Arguments that could not be compared yet, because a type parameter was still open.
        let mut later: Vec<(Ty, &Ty, Span)> = Vec::new();
        // So do variants without their enum, such as `.Leaf`, when their type parameters are still open.
        let mut is_unclear = false;
        // What closures give that always fail.
        let mut empty: Vec<String> = Vec::new();
        for turn in 0..3 {
            for (param, value) in signature.params.iter().zip(&chosen) {
                let Some(value) = value else { continue };
                let wanted_turn = match &value.kind {
                    ExprKind::Closure { .. } => 2,
                    _ if is_short_variant(value) && matches!(param.ty.present(), Ty::Generic(..)) => 1,
                    // In `max(0, price)`, the other argument says what kind of number this is.
                    _ if is_flexible(value) && matches!(param.ty, Ty::Param(_)) && signature.params.iter().zip(&chosen).any(|(p, v)| p.ty == param.ty && v.is_some_and(|v| !is_literal(v))) => 1,
                    _ => 0,
                };
                if turn != wanted_turn {
                    continue;
                }
                let ty = self.argument(value, &param.ty, known, &signature, &errors);
                is_unclear |= ty.is_unknown();
                if let (Ty::Func { result: wanted, .. }, Ty::Func { result, .. }) = (&param.ty, &ty)
                    && let (Ty::Param(name), Ty::Never) = (&**wanted, &**result)
                {
                    empty.push(name.clone());
                }
                if has_open_params(&param.ty.fill(known), &signature, known) {
                    later.push((ty.clone(), &param.ty, value.span));
                }
                if signature.passes_errors
                    && let Ty::Func { fails: more, .. } = ty
                {
                    fails.extend(more);
                }
            }
        }
        // A trait that a type parameter must have can settle others: `T sum_all<S: Source<T>, T>(S source)`.
        for (name, bounds) in &signature.generics {
            let Some(ty) = known.get(name).cloned() else { continue };
            for bound in bounds {
                if let Bound::Trait(id, args) = bound
                    && let Some(found) = self.trait_of(&ty, *id)
                {
                    for (other, _) in &signature.generics {
                        args.iter().zip(&found).for_each(|(a, b)| unify(a, b, known, other));
                    }
                }
            }
        }
        for (name, bounds) in &signature.generics {
            if !known.contains_key(name)
                && let Some(expected) = expected
            {
                unify(&signature.result, expected.present(), known, name);
            }
            let Some(ty) = known.get(name).cloned() else {
                if errors.contains(name) {
                    known.insert(name.clone(), Ty::Errors(Vec::new()));
                    continue;
                }
                if empty.contains(name) {
                    known.insert(name.clone(), Ty::Void);
                    continue;
                }
                // If an argument has a mistake, that is the one to report.
                if missing.is_empty() && !is_unclear {
                    let help = format!("state it, as in `{}<Int>(...)`, or give the result a type", signature.name);
                    self.error_help(span, format!("the type `{name}` of `{}` is not clear", signature.name), help);
                }
                known.insert(name.clone(), Ty::Unknown);
                continue;
            };
            // What the work for an actor or a limit gives is only passed on.
            let may_be_none = signature.passes_errors && matches!(signature.name.as_str(), "ask" | "run" | "retry" | "within");
            if ty.is_optional() && !may_be_none {
                self.error_help(span, format!("`{name}` of `{}` would be `{}`, but type parameters cannot be optional", signature.name, self.show(&ty)), "remove missing values first, with `filter` or `??`");
                known.insert(name.clone(), Ty::Unknown);
                continue;
            }
            let bounds: Vec<Bound> = bounds.iter().map(|b| fill_bound(b, known)).collect();
            if !self.check_bounds(&signature.name, name, &bounds, &ty, span) {
                known.insert(name.clone(), Ty::Unknown);
            }
        }
        for (ty, wanted, at) in later {
            let wanted = wanted.fill(known);
            if !self.fits_argument(&ty, &wanted, signature.passes_errors) {
                self.mismatch(&ty, &wanted, at);
            }
        }
        fails.extend(fill_errors(&signature.fails, known));
        self.raise(&fails, span);
        signature.result.fill(known)
    }

    /// Literals take their type from the context, so a type parameter that only a literal would settle is looked up
    /// first in the closures that state their types, and then in what the call should give: `Decimal d = items.fold(0, ...)`.
    fn settle_literals(&mut self, signature: &Signature, chosen: &[Option<&Expr>], known: &mut Known, expected: Option<&Ty>) {
        for (param, value) in signature.params.iter().zip(chosen) {
            let (Ty::Param(name), Some(value)) = (&param.ty, value) else { continue };
            if known.contains_key(name) || !is_flexible(value) || !signature.generics.iter().any(|(n, _)| n == name) {
                continue;
            }
            for (param, value) in signature.params.iter().zip(chosen) {
                if let (Ty::Func { params, .. }, Some(Expr { kind: ExprKind::Closure { types, .. }, .. })) = (&param.ty, value) {
                    // Mistakes in these types are reported when the closure is checked.
                    let count = self.errors.len();
                    for (wanted, written) in params.iter().zip(types) {
                        let ty = self.resolve(written);
                        unify(wanted, &ty, known, name);
                    }
                    self.errors.truncate(count);
                }
            }
            if let Some(expected) = expected.map(Ty::present)
                && !is_open(expected)
                && !expected.is_unknown()
                && !matches!(expected, Ty::Void | Ty::None)
            {
                unify(&signature.result, expected, known, name);
            }
        }
    }

    /// Checks that a type parameter may stand for a type. `of` is what has the type parameter.
    /// Gives `false` if the type cannot be used at all.
    fn check_bounds(&mut self, of: &str, name: &str, bounds: &[Bound], ty: &Ty, span: Span) -> bool {
        if bounds.contains(&Bound::Error) && !self.satisfies(ty, &Bound::Error) {
            self.error_help(span, format!("`{name}` of `{of}` would be `{}`, which cannot be an error", self.show(ty)), "use a `data` or `enum` value");
            return false;
        }
        for bound in bounds {
            if !self.satisfies(ty, bound) {
                let what = match bound {
                    Bound::Ord => "has no order",
                    Bound::Number => "is not a number",
                    Bound::Hash => "cannot be a key",
                    Bound::Sendable => "cannot go to a parallel task",
                    Bound::Error => "cannot be an error",
                    Bound::Any => "cannot be here",
                    Bound::Eq => "cannot be compared",
                    Bound::Trait(..) => &format!("is not `{}`", self.show_bound(bound)),
                };
                let message = format!("`{of}` needs `{name}: {}`, but `{}` {what}", self.show_bound(bound), self.show(ty));
                self.error(span, message);
            }
        }
        true
    }

    fn show_bound(&self, bound: &Bound) -> String {
        match bound {
            Bound::Eq => "Eq".into(),
            Bound::Hash => "Hash".into(),
            Bound::Ord => "Ord".into(),
            Bound::Number => "Number".into(),
            Bound::Sendable => "Sendable".into(),
            Bound::Error => "an error".into(),
            Bound::Any => "anything".into(),
            Bound::Trait(id, args) if args.is_empty() => self.types[*id].name.clone(),
            Bound::Trait(id, args) => self.show(&Ty::Generic(*id, args.clone())),
        }
    }

    fn argument(&mut self, value: &Expr, wanted: &Ty, known: &mut Known, signature: &Signature, errors: &[String]) -> Ty {
        // `learn_errors` finds the errors of functions.
        let is_function = matches!(wanted.present(), Ty::Func { .. }) || matches!(wanted.present(), Ty::List(item) if matches!(**item, Ty::Func { .. }));
        let open: Vec<&String> = signature
            .generics
            .iter()
            .map(|(name, _)| name)
            .filter(|name| !known.contains_key(*name) && (!errors.contains(name) || !is_function) && wanted.any(&mut |t| matches!(t, Ty::Param(p) if p == *name)))
            .collect();
        let filled = wanted.fill(known);
        if open.is_empty() {
            let ty = self.separate(|c| c.expr(value, Some(&filled)));
            learn_errors(wanted, &ty, known, errors);
            let filled = wanted.fill(known);
            let branches = matches!(value.kind, ExprKind::If { .. } | ExprKind::Match { .. });
            if !branches && !self.fits_argument(&ty, &filled, signature.passes_errors) {
                self.mismatch(&ty, &filled, value.span);
            }
            return ty;
        }
        // Closures still need their parameter types; other values are read on their own.
        // `?` marks the open ones, so they are not confused with the caller's own type parameters.
        // They are filled in together with the known ones, which may mention a parameter of the caller with the same name.
        let mut marks = known.clone();
        marks.extend(open.iter().map(|name| (name.to_string(), Ty::Param(format!("?{name}")))));
        let marked = wanted.fill(&marks);
        let guide = (matches!(value.kind, ExprKind::Closure { .. }) || is_short_variant(value)).then_some(&marked).filter(|t| !matches!(t, Ty::Param(_)));
        let ty = self.separate(|c| c.expr(value, guide));
        let ty = self.as_sendable(value, ty, Some(wanted));
        learn_errors(wanted, &ty, known, errors);
        // A value with a trait tells what the trait's type parameters stand for.
        let as_trait = match wanted.present() {
            Ty::Generic(id, _) if ty.present().id() != Some(*id) => self.trait_of(ty.present(), *id).map(|args| Ty::Generic(*id, args)),
            _ => None,
        };
        for name in open {
            unify(wanted, as_trait.as_ref().unwrap_or(&ty), known, name);
        }
        let filled = wanted.fill(known);
        if !has_open_params(&filled, signature, known) && !self.fits_argument(&ty, &filled, signature.passes_errors) {
            self.mismatch(&ty, &filled, value.span);
        }
        ty
    }

    fn fits_argument(&self, ty: &Ty, wanted: &Ty, passes_errors: bool) -> bool {
        match (ty, wanted) {
            (Ty::Func { pure, sendable, params, result, .. }, Ty::Func { .. }) if passes_errors => {
                let quiet = Ty::Func { pure: *pure, sendable: *sendable, params: params.clone(), result: result.clone(), fails: Vec::new() };
                self.fits(&quiet, wanted)
            }
            _ => self.fits(ty, wanted),
        }
    }
}

impl Shapes<Ty> for Checker<'_> {
    fn shapes(&self, ty: &Ty) -> Option<Vec<Shape>> {
        Some(match ty {
            Ty::Bool => vec![Shape::Bool(true), Shape::Bool(false)],
            Ty::Optional(_) => vec![Shape::None, Shape::Present],
            Ty::Tuple(_) => vec![Shape::Tuple],
            Ty::Errors(all) => (0..all.len()).map(Shape::Case).collect(),
            Ty::Named(id) | Ty::Generic(id, _) => match &self.types[*id].kind {
                TypeKindInfo::Enum(all) => (0..all.len()).map(Shape::Case).collect(),
                TypeKindInfo::Data(_) => vec![Shape::Tuple],
                _ => return None,
            },
            _ => return None,
        })
    }

    fn parts(&self, ty: &Ty, shape: &Shape) -> Vec<Ty> {
        match (ty, shape) {
            (Ty::Optional(inner), Shape::Present) => vec![(**inner).clone()],
            (Ty::Tuple(parts), Shape::Tuple) => parts.clone(),
            (Ty::Errors(all), Shape::Case(i)) => vec![all[*i].clone()],
            (Ty::List(element), Shape::Length { count, .. }) => vec![(**element).clone(); *count],
            (Ty::Named(_) | Ty::Generic(..), Shape::Tuple) => self.data_fields(ty).unwrap_or_default().into_iter().map(|f| f.ty).collect(),
            (Ty::Named(id) | Ty::Generic(id, _), Shape::Case(i)) => match &self.types[*id].kind {
                TypeKindInfo::Enum(all) => self.types[*id].filled(&all[*i].1, ty.args()).iter().map(|f| f.ty.clone()).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    fn write(&self, ty: &Ty, shape: &Shape, parts: &[String]) -> String {
        match (ty, shape) {
            (_, Shape::None) => "none".into(),
            (Ty::Optional(_), Shape::Present) => if parts[0] == "_" { "a value".into() } else { parts[0].clone() },
            (_, Shape::Bool(b)) => b.to_string(),
            (Ty::Named(_) | Ty::Generic(..), Shape::Tuple) if parts.iter().all(|p| p == "_") => "_".into(),
            (Ty::Named(id) | Ty::Generic(id, _), Shape::Tuple) => format!("{}({})", self.types[*id].name, parts.join(", ")),
            (_, Shape::Length { gap, .. }) => {
                let mut parts = parts.to_vec();
                if let Some(gap) = gap {
                    parts.insert(*gap, "..".into());
                }
                format!("[{}]", parts.join(", "))
            }
            (_, Shape::Tuple) => format!("({})", parts.join(", ")),
            (_, Shape::Literal(text)) => text.clone(),
            (Ty::Errors(_), Shape::Case(_)) if parts[0] != "_" => parts[0].clone(),
            (Ty::Errors(all), Shape::Case(i)) => format!("{} e", self.show(&all[*i])),
            (Ty::Named(id) | Ty::Generic(id, _), Shape::Case(i)) => match &self.types[*id].kind {
                TypeKindInfo::Enum(all) if parts.is_empty() => format!(".{}", all[*i].0),
                TypeKindInfo::Enum(all) => format!(".{}({})", all[*i].0, parts.join(", ")),
                _ => "_".into(),
            },
            _ => "_".into(),
        }
    }
}

// ---------------------------------------------------------------- Helpers

fn source_name(sources: &Sources, module: usize) -> &str {
    &sources.modules[module].name
}

pub(crate) fn show_type(types: &[TypeInfo], ty: &Ty) -> String {
    write_type(ty, &|id| types[id].name.clone())
}

fn write_type(ty: &Ty, name: &dyn Fn(usize) -> String) -> String {
    let list = |ts: &[Ty], sep: &str| ts.iter().map(|t| write_type(t, name)).collect::<Vec<_>>().join(sep);
    match ty {
        Ty::Int => "Int".into(),
        Ty::Sized(sized) => sized.to_string(),
        Ty::Float => "Float".into(),
        Ty::Bool => "Bool".into(),
        Ty::Str => "String".into(),
        Ty::Char => "Char".into(),
        Ty::Decimal => "Decimal".into(),
        Ty::Date => "Date".into(),
        Ty::Duration => "Duration".into(),
        Ty::Instant => "Instant".into(),
        Ty::Pointer => "Pointer".into(),
        Ty::Bytes => "Bytes".into(),
        Ty::Scope => "Scope".into(),
        Ty::Sender(t) => format!("Sender<{}>", write_type(t, name)),
        Ty::Receiver(t) => format!("Receiver<{}>", write_type(t, name)),
        Ty::Mutex(t) => format!("Mutex<{}>", write_type(t, name)),
        Ty::Actor(t) => format!("Actor<{}>", write_type(t, name)),
        Ty::Shared(kind, ts) if ts.is_empty() => kind.name().into(),
        Ty::Shared(kind, ts) => format!("{}<{}>", kind.name(), list(ts, ", ")),
        Ty::Atomic => "Atomic".into(),
        Ty::File => "File".into(),
        Ty::Range => "range".into(),
        Ty::Task(t, fails) => {
            let result = if **t == Ty::Void { String::new() } else { format!("<{}>", write_type(t, name)) };
            let fails = if fails.is_empty() { String::new() } else { format!(" fails {}", list(fails, " | ")) };
            format!("Task{result}{fails}")
        }
        Ty::Pipeline(t, fails) => {
            let fails = if fails.is_empty() { String::new() } else { format!(" fails {}", list(fails, " | ")) };
            format!("pipeline of {}{fails}", write_type(t, name))
        }
        Ty::Id(id, args) if args.is_empty() => format!("Id<{}>", name(*id)),
        Ty::Id(id, args) => format!("Id<{}<{}>>", name(*id), list(args, ", ")),
        Ty::Void => "void".into(),
        Ty::List(t) if matches!(**t, Ty::Func { .. }) || matches!(&**t, Ty::Task(_, fails) if !fails.is_empty()) => format!("({})[]", write_type(t, name)),
        Ty::List(t) => format!("{}[]", write_type(t, name)),
        Ty::Map(k, v) => format!("Map<{}, {}>", write_type(k, name), write_type(v, name)),
        Ty::Buffer(t) => format!("Buffer<{}>", write_type(t, name)),
        Ty::Set(t) => format!("Set<{}>", write_type(t, name)),
        Ty::Entry(k, v) => format!("Entry<{}, {}>", write_type(k, name), write_type(v, name)),
        Ty::Optional(t) => format!("{}?", write_type(t, name)),
        Ty::Tuple(ts) => format!("({})", list(ts, ", ")),
        Ty::Func { pure, sendable, params, result, fails } => {
            let mark = [("pure ", pure), ("sendable ", sendable)].iter().filter(|(_, is)| **is).map(|(m, _)| *m).collect::<String>();
            let fails = if fails.is_empty() { String::new() } else { format!(" fails {}", list(fails, " | ")) };
            format!("{mark}({}) => {}{fails}", list(params, ", "), write_type(result, name))
        }
        Ty::Named(id) => name(*id),
        Ty::Generic(MULTIPLY, args) if args[0] != args[1] => format!("Multiply<{}>", write_type(&args[1], name)),
        Ty::Generic(id, _) if let Some((law, ..)) = LAWS.iter().find(|(_, at, _)| at == id) => law.to_string(),
        Ty::Generic(id, args) => format!("{}<{}>", name(*id), list(args, ", ")),
        Ty::Param(param) => param.clone(),
        Ty::Errors(ts) if ts.is_empty() => "nothing".into(),
        Ty::Errors(ts) => list(ts, " | "),
        Ty::None => "none".into(),
        Ty::Never => "nothing".into(),
        Ty::Unknown => "unknown".into(),
    }
}

/// The group in the prelude with the members of a built-in type, or `""`.
fn library_group(ty: &Ty) -> &'static str {
    match ty {
        Ty::Generic(RESULT, _) => "Result",
        Ty::Named(ORDER) => "Order",
        Ty::Generic(id, _) | Ty::Named(id) => collection_name(*id).unwrap_or(""),
        Ty::Str => "Text",
        Ty::Int | Ty::Sized(_) => "Whole",
        Ty::List(_) => "List",
        Ty::Range => "Range",
        Ty::Map(..) => "Map",
        Ty::Set(_) => "Set",
        Ty::Buffer(_) => "Buffer",
        Ty::Decimal => "Decimal",
        Ty::Date => "Day",
        Ty::Duration => "Duration",
        Ty::Instant => "Instant",
        Ty::Bytes => "Bytes",
        Ty::Task(..) => "Task",
        Ty::Pipeline(..) => "Pipeline",
        Ty::Sender(_) => "Sender",
        Ty::Receiver(_) => "Receiver",
        Ty::Mutex(_) => "Mutex",
        Ty::Actor(_) => "Actor",
        Ty::Shared(kind, _) => kind.name(),
        Ty::Atomic => "Atomic",
        Ty::File => "File",
        _ => "",
    }
}

fn has_library_member(ty: &Ty, name: &str) -> bool {
    library(library_group(ty), name).is_some() || (matches!(ty, Ty::Entry(..)) && matches!(name, "key" | "value"))
}

/// Stands for a pattern of another type. It covers nothing, so the cases after it are not reported as well.
fn wrong_pattern() -> Pat {
    Pat::Shape(Shape::Literal(String::new()), Vec::new())
}

fn fill_bound(bound: &Bound, known: &Known) -> Bound {
    match bound {
        Bound::Trait(id, args) => Bound::Trait(*id, args.iter().map(|t| t.fill(known)).collect()),
        other => other.clone(),
    }
}

fn fill_signature(mut signature: Signature, known: &Known) -> Signature {
    signature.params.iter_mut().for_each(|p| p.ty = p.ty.fill(known));
    signature.result = signature.result.fill(known);
    signature.fails = fill_errors(&signature.fails, known);
    signature.generics.iter_mut().for_each(|(_, bounds)| bounds.iter_mut().for_each(|b| *b = fill_bound(b, known)));
    signature
}

fn is_common(id: Option<usize>) -> bool {
    common_names().iter().any(|(_, common)| id == Some(*common))
}

/// `.Leaf` or `.Node(...)`, which need to be told their enum.
fn is_short_variant(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Variant(_) => true,
        ExprKind::Call { function, .. } => matches!(function.kind, ExprKind::Variant(_)),
        _ => false,
    }
}

/// Whether some type could be both, whatever their type parameters stand for.
pub(crate) fn overlap(a: &Ty, b: &Ty) -> bool {
    let all = |a: &[Ty], b: &[Ty]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| overlap(a, b));
    match (a, b) {
        (Ty::Param(_), _) | (_, Ty::Param(_)) => true,
        (Ty::List(a), Ty::List(b)) | (Ty::Set(a), Ty::Set(b)) | (Ty::Optional(a), Ty::Optional(b)) | (Ty::Buffer(a), Ty::Buffer(b)) => overlap(a, b),
        (Ty::Sender(a), Ty::Sender(b)) | (Ty::Receiver(a), Ty::Receiver(b)) | (Ty::Mutex(a), Ty::Mutex(b)) | (Ty::Actor(a), Ty::Actor(b)) | (Ty::Task(a, _), Ty::Task(b, _)) => overlap(a, b),
        (Ty::Map(a, b), Ty::Map(c, d)) | (Ty::Entry(a, b), Ty::Entry(c, d)) => overlap(a, c) && overlap(b, d),
        (Ty::Tuple(a), Ty::Tuple(b)) => all(a, b),
        (Ty::Shared(i, a), Ty::Shared(j, b)) => i == j && all(a, b),
        (Ty::Generic(i, a), Ty::Generic(j, b)) | (Ty::Id(i, a), Ty::Id(j, b)) => i == j && all(a, b),
        (Ty::Func { params: a, result: ra, .. }, Ty::Func { params: b, result: rb, .. }) => all(a, b) && overlap(ra, rb),
        _ => a == b,
    }
}

fn is_jump(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Return(_) | ExprKind::Fail(_) | ExprKind::Break | ExprKind::Continue)
}

/// Values that take their type from what is around them.
fn is_flexible(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Variant(_) | ExprKind::None | ExprKind::List(_) => true,
        ExprKind::Unary { op: UnaryOp::Negate, value } => is_flexible(value),
        ExprKind::Call { function, .. } => matches!(function.kind, ExprKind::Variant(_)),
        ExprKind::Binary { left, right, .. } => is_flexible(left) && is_flexible(right),
        _ => false,
    }
}

fn is_literal(expr: &Expr) -> bool {
    is_flexible(expr) || matches!(expr.kind, ExprKind::Str(_) | ExprKind::Char(_) | ExprKind::Bool(_))
}

/// Whether a type mentions a type parameter that is still being worked out.
fn is_open(ty: &Ty) -> bool {
    ty.any(&mut |t| matches!(t, Ty::Param(name) if name.starts_with('?')))
}

fn has_open_params(ty: &Ty, signature: &Signature, known: &Known) -> bool {
    ty.any(&mut |t| matches!(t, Ty::Param(p) if !known.contains_key(p) && signature.generics.iter().any(|(n, _)| n == p)))
}

/// Finds the type parameters that stand for errors in a type. `inside` says whether the type itself follows `fails`.
fn names_of_errors(ty: &Type, inside: bool, out: &mut HashSet<String>) {
    match &ty.kind {
        TypeKind::Named { path, args } => {
            if let ([name], true) = (&path[..], inside) {
                out.insert(name.text.clone());
            }
            args.iter().for_each(|t| names_of_errors(t, false, out));
        }
        TypeKind::List(inner) | TypeKind::Optional(inner) => names_of_errors(inner, false, out),
        TypeKind::Tuple(all) => all.iter().for_each(|t| names_of_errors(t, false, out)),
        TypeKind::AnyOf(all) => all.iter().for_each(|t| names_of_errors(t, true, out)),
        TypeKind::Function { params, result, fails, .. } => {
            params.iter().for_each(|t| names_of_errors(t, false, out));
            if let ResultType::Type(result) = &**result {
                names_of_errors(result, false, out);
            }
            fails.iter().for_each(|t| names_of_errors(t, true, out));
        }
    }
}

/// Adds what a function can fail with to the type parameters that stand for its errors.
fn learn_errors(wanted: &Ty, found: &Ty, known: &mut Known, names: &[String]) {
    match (wanted, found) {
        (Ty::Func { fails: wanted, .. }, Ty::Func { fails: found, .. }) => {
            let Some(Ty::Param(name)) = wanted.iter().find(|t| matches!(t, Ty::Param(name) if names.contains(name))) else { return };
            let mut all = match known.remove(name) {
                Some(Ty::Errors(all)) => all,
                Some(one) => vec![one],
                None => Vec::new(),
            };
            // `fails E | IoError` leaves `IoError` out of `E`.
            // The caller may have a type parameter with the same name, which is not this one.
            let is_this = |t: &Ty| matches!(t, Ty::Param(n) if n == name);
            all.extend(found.iter().filter(|t| is_this(t) || !wanted.contains(t)).cloned());
            known.insert(name.clone(), errors_type(&all));
        }
        (Ty::List(wanted) | Ty::Optional(wanted), Ty::List(found) | Ty::Optional(found)) => learn_errors(wanted, found, known, names),
        (Ty::Optional(wanted), _) => learn_errors(wanted, found, known, names),
        _ => {}
    }
}

/// Finds what the type parameter `name` must be for `wanted` to become `found`.
fn unify(wanted: &Ty, found: &Ty, known: &mut Known, name: &str) {
    match (wanted, found) {
        (Ty::Param(p), _) if p == name => {
            if !known.contains_key(name) && *found != Ty::Never {
                known.insert(name.into(), found.clone());
            }
        }
        (Ty::Optional(a), Ty::Optional(b)) => unify(a, b, known, name),
        (Ty::Optional(_), Ty::None) => {}
        (Ty::Optional(a), _) => unify(a, found, known, name),
        (Ty::List(a), Ty::List(b)) | (Ty::Set(a), Ty::Set(b)) | (Ty::Buffer(a), Ty::Buffer(b)) | (Ty::Task(a, _), Ty::Task(b, _)) => unify(a, b, known, name),
        (Ty::Sender(a), Ty::Sender(b)) | (Ty::Receiver(a), Ty::Receiver(b)) | (Ty::Mutex(a), Ty::Mutex(b)) | (Ty::Actor(a), Ty::Actor(b)) => unify(a, b, known, name),
        (Ty::Map(a, b), Ty::Map(c, d)) | (Ty::Entry(a, b), Ty::Entry(c, d)) => {
            unify(a, c, known, name);
            unify(b, d, known, name);
        }
        (Ty::Shared(a, x), Ty::Shared(b, y)) if a == b => x.iter().zip(y).for_each(|(a, b)| unify(a, b, known, name)),
        (Ty::Generic(a, x), Ty::Generic(b, y)) | (Ty::Id(a, x), Ty::Id(b, y)) if a == b => x.iter().zip(y).for_each(|(a, b)| unify(a, b, known, name)),
        (Ty::Tuple(a), Ty::Tuple(b)) => a.iter().zip(b).for_each(|(a, b)| unify(a, b, known, name)),
        (Ty::Func { params: a, result: ra, .. }, Ty::Func { params: b, result: rb, .. }) => {
            a.iter().zip(b).for_each(|(a, b)| unify(a, b, known, name));
            unify(ra, rb, known, name);
        }
        _ => {}
    }
}

pub(crate) fn is_real_date(year: u32, month: u32, day: u32) -> bool {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=9999).contains(&year) && (1..=days).contains(&day)
}

fn count(n: usize, what: &str) -> String {
    match n {
        0 => format!("no {what}s"),
        1 => format!("1 {what}"),
        _ => format!("{n} {what}s"),
    }
}

fn literal_text(value: &ExprKind) -> String {
    match value {
        ExprKind::Int(text) | ExprKind::Float(text) => text.clone(),
        ExprKind::Char(c) => format!("{c:?}"),
        ExprKind::Str(parts) => match parts.first() {
            Some(StrPart::Text(text)) => format!("{text:?}"),
            _ => "\"\"".into(),
        },
        ExprKind::Unary { value, .. } => format!("-{}", literal_text(&value.kind)),
        _ => "_".into(),
    }
}

/// Adds "did you mean" if a known name is a near miss.
fn suggest<'n>(diag: Diag, name: &str, known: impl IntoIterator<Item = &'n str>) -> Diag {
    let limit = (name.chars().count().div_ceil(3)).clamp(1, 3);
    let best = known.into_iter().map(|k| (distance(name, k), k)).filter(|(d, _)| *d <= limit).min();
    match best {
        Some((_, known)) => diag.help(format!("did you mean `{known}`?")),
        None => diag,
    }
}

/// How many letters must change to turn one word into the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], next);
        }
    }
    row[b.len()]
}

// Finding which variables are assigned. `inside` says whether the code counts yet, and `closures` whether
// entering a closure makes it count.

fn assigned_in_block(block: &Block, inside: bool, closures: bool, out: &mut HashSet<String>) {
    for stmt in &block.stmts {
        assigned_in_stmt(stmt, inside, closures, out);
    }
}

fn assigned_in_stmt(stmt: &Stmt, inside: bool, closures: bool, out: &mut HashSet<String>) {
    let mut expr = |e: &Expr| assigned_in_expr(e, inside, closures, out);
    match &stmt.kind {
        StmtKind::Declare { value, .. } => value.iter().for_each(expr),
        StmtKind::Use { value, .. } | StmtKind::Assert { value, .. } => expr(value),
        StmtKind::Expr(value) => expr(value),
        StmtKind::Assign { place, value, .. } => {
            expr(place);
            expr(value);
            let mut root = place;
            while let ExprKind::Member { object, .. } | ExprKind::Index { object, .. } = &root.kind {
                root = object;
            }
            if let (ExprKind::Name(name), true) = (&root.kind, inside) {
                out.insert(name.clone());
            }
        }
        StmtKind::ParallelFor { items, at_once, work } => {
            assigned_in_expr(items, inside, closures, out);
            at_once.iter().for_each(|e| assigned_in_expr(e, inside, closures, out));
            assigned_in_expr(work, inside, closures, out);
        }
        StmtKind::For { items, body, .. } => {
            expr(items);
            assigned_in_block(body, inside, closures, out);
        }
        StmtKind::While { condition, body, .. } => {
            expr(condition);
            assigned_in_block(body, inside, closures, out);
        }
        StmtKind::Scope { body, .. } => assigned_in_block(body, inside, closures, out),
        StmtKind::Defer(Body_::Block(body)) => assigned_in_block(body, inside, closures, out),
        StmtKind::Defer(Body_::Expr(value)) => expr(value),
        StmtKind::Widget { widget, children } => {
            expr(widget);
            assigned_in_block(children, inside, closures, out);
        }
    }
}

fn assigned_in_expr(e: &Expr, inside: bool, closures: bool, out: &mut HashSet<String>) {
    let mut expr = |e: &Expr| assigned_in_expr(e, inside, closures, out);
    match &e.kind {
        ExprKind::Closure { body, .. } => match &**body {
            Body_::Block(block) => assigned_in_block(block, inside || closures, closures, out),
            Body_::Expr(value) => assigned_in_expr(value, inside || closures, closures, out),
        },
        ExprKind::Parallel(works) => works.iter().for_each(expr),
        ExprKind::Block(block) | ExprKind::Unsafe(block) => assigned_in_block(block, inside, closures, out),
        ExprKind::If { condition, then, otherwise, .. } => {
            expr(condition);
            otherwise.iter().for_each(|e| expr(e));
            assigned_in_block(then, inside, closures, out);
        }
        ExprKind::Match { value, arms } => {
            expr(value);
            for arm in arms {
                arm.guard.iter().for_each(&mut expr);
                expr(&arm.body);
            }
        }
        ExprKind::CatchBlock { value, body, .. } => {
            expr(value);
            assigned_in_block(body, inside, closures, out);
        }
        ExprKind::Fallback { value, fallback } | ExprKind::Catch { value, fallback } => {
            expr(value);
            expr(fallback);
        }
        ExprKind::Binary { left, right, .. } => {
            expr(left);
            expr(right);
        }
        ExprKind::Range { start, end, .. } => [start, end].into_iter().flatten().for_each(|e| expr(e)),
        ExprKind::Index { object, index } => {
            expr(object);
            expr(index);
        }
        ExprKind::Call { function, args, .. } => {
            expr(function);
            args.iter().for_each(|a| expr(&a.value));
        }
        ExprKind::With { object, fields } => {
            expr(object);
            fields.iter().for_each(|(_, v)| expr(v));
        }
        ExprKind::Member { object, .. } => expr(object),
        ExprKind::Unary { value, .. } | ExprKind::Try(value) | ExprKind::Fail(value) => expr(value),
        ExprKind::Return(value) => value.iter().for_each(|e| expr(e)),
        ExprKind::List(items) | ExprKind::Tuple(items) => items.iter().for_each(expr),
        ExprKind::Map(entries) => entries.iter().for_each(|(k, v)| {
            expr(k);
            expr(v);
        }),
        ExprKind::Str(parts) => parts.iter().for_each(|p| {
            if let StrPart::Expr(e) = p {
                expr(e);
            }
        }),
        _ => {}
    }
}
