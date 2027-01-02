//! The syntax tree. It records what was written; the type checker decides what it means.

use crate::diag::Span;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub items: Vec<Item>,
}

/// Who can use an item. Later ones include the earlier ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Visibility {
    /// Only its own file. This is the default.
    Private,
    /// Every file of the program or package: `pub`.
    Internal,
    /// Other packages too: `pub ext`.
    External,
}

impl Visibility {
    /// How it is written.
    pub fn word(self) -> &'static str {
        match self {
            Visibility::Private => "",
            Visibility::Internal => "pub",
            Visibility::External => "pub ext",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub visibility: Visibility,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ItemKind {
    Import(Vec<Name>),
    Const { ty: Type, name: Name, value: Expr },
    Distinct { name: Name, base: Type },
    Data(TypeDecl),
    Entity(TypeDecl),
    Enum { name: Name, generics: Vec<Generic>, traits: Vec<Type>, variants: Vec<Variant>, members: Vec<Member> },
    /// The version is 1 if none is written.
    Store { name: Name, version: Option<Version>, members: Vec<Member> },
    Trait { name: Name, generics: Vec<Generic>, functions: Vec<Function> },
    Extend { generics: Vec<Generic>, ty: Type, traits: Vec<Type>, members: Vec<Member> },
    /// `library` is what follows `from`.
    Extern { abi: Text, library: Option<Text>, functions: Vec<Function> },
    Function(Function),
    View(View),
    Test { name: String, inputs: Vec<Param>, body: Block },
    /// Only the entry file may have these; that is checked later.
    Stmt(Stmt),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypeDecl {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub header: Vec<Param>,
    pub traits: Vec<Type>,
    pub members: Vec<Member>,
    /// For `data` that is declared among C functions: its attributes. Its fields are laid out as in C.
    pub foreign: Option<Vec<Name>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    pub name: Name,
    pub fields: Vec<Param>,
}

/// A parameter, or a field in a header.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub ty: Type,
    /// Written with `!`. Only entity headers allow it.
    pub constant: bool,
    pub name: Name,
    pub default: Option<Expr>,
    /// How a C function gets it.
    pub passing: Passing,
    /// `128` in `String tip[128]`, a field that holds its text itself. Only C has these.
    pub room: Option<(u32, Span)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Passing {
    #[default]
    Plain,
    /// `in`: by its address, and C only reads it.
    In,
    /// `ref`: by its address, and C may change it.
    Ref,
    /// `keep`: a function that C calls later too.
    Keep,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub kind: MemberKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MemberKind {
    Field { ty: Type, constant: bool, name: Name, value: Option<Expr> },
    Computed { ty: Type, name: Name, value: Expr },
    Function(Function),
    /// The function always has an inferred result and a block for a body.
    Action { function: Function, when: Option<Expr> },
    Rule { text: String, condition: Expr },
    /// `many Invoice invoices by customer`
    Many { ty: Type, name: Name, by: Name },
    Table { ty: Type, name: Name },
    /// `expose person.name, person.email`
    Expose(Vec<Vec<Name>>),
    View(View),
    /// `upgrade 3 { ... }` in a store: how to make version 3 out of version 2.
    Upgrade { version: Version, changes: Vec<Change> },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub number: u32,
    pub span: Span,
}

/// One line of an upgrade step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// `Customer`, `Customer.mail`, `Shape.Circle.size` or `Page<Int>.total`. The types in `< >` are part of the name.
    pub path: Vec<Name>,
    pub kind: ChangeKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ChangeKind {
    Rename(Name),
    Drop,
    Set(Expr),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Function {
    pub pure: bool,
    /// For `memo`: how many results are remembered.
    pub memo: Option<usize>,
    /// Attributes such as `@blocking`.
    pub attributes: Vec<Name>,
    pub result: ResultType,
    pub name: Name,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub fails: Vec<Type>,
    pub body: Option<Body>,
    /// The name that C knows it by, if that is another one.
    pub symbol: Option<Text>,
    /// What C code fills in, which becomes part of the result.
    pub outs: Vec<Out>,
}

/// `out Database? db`, or `out String text[size]`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Out {
    pub ty: Type,
    pub name: Name,
    /// The parameter that says how much text fits.
    pub size: Option<Name>,
    /// How many ordinary parameters come before it.
    pub after: usize,
    /// The ordinary parameter that it is the new value of, for `ref`.
    pub changes: Option<usize>,
}

/// A piece of plain text and its place.
pub type Text = Name;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ResultType {
    /// Written `func`.
    Inferred,
    Void,
    Type(Type),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Generic {
    pub name: Name,
    pub bounds: Vec<Type>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Body {
    Block(Block),
    Expr(Box<Expr>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub name: Option<Name>,
    pub params: Vec<Param>,
    pub body: Block,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Type {
    pub kind: TypeKind,
    pub span: Span,
}

impl Type {
    /// The type as the checker writes it.
    pub fn text(&self) -> String {
        let all = |types: &[Type]| types.iter().map(Type::text).collect::<Vec<_>>().join(", ");
        match &self.kind {
            TypeKind::Named { path, args } => named_text(&path.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("."), args),
            TypeKind::List(inner) => format!("{}[]", inner.text()),
            TypeKind::Optional(inner) => format!("{}?", inner.text()),
            TypeKind::Tuple(parts) => format!("({})", all(parts)),
            TypeKind::AnyOf(all) => all.iter().map(Type::text).collect::<Vec<_>>().join(" | "),
            TypeKind::Function { params, .. } => format!("({}) => ...", all(params)),
        }
    }
}

/// `Page<Int>`, or just the name if there is nothing in `< >`.
pub fn named_text(name: &str, args: &[Type]) -> String {
    if args.is_empty() { name.into() } else { format!("{name}<{}>", args.iter().map(Type::text).collect::<Vec<_>>().join(", ")) }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TypeKind {
    Named { path: Vec<Name>, args: Vec<Type> },
    List(Box<Type>),
    Optional(Box<Type>),
    Tuple(Vec<Type>),
    /// `IoError | JsonError`, which only stands between `<` and `>`.
    AnyOf(Vec<Type>),
    /// `sendable` says that it can go to a parallel task.
    /// `pure` says that calling it has no effects.
    Function { pure: bool, sendable: bool, params: Vec<Type>, result: Box<ResultType>, fails: Vec<Type> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StmtKind {
    /// `ty` is `None` for `var`. `names` has several entries for `var! (a, b) = ...`.
    Declare { ty: Option<Type>, constant: bool, names: Vec<Name>, value: Option<Expr> },
    /// `close` is the call at the end of the block, `name.close()`.
    Use { name: Name, value: Expr, close: Body },
    Assign { place: Expr, op: AssignOp, value: Expr },
    For { variable: bool, pattern: Pattern, items: Expr, body: Block },
    /// `parallel for`. `work` is a closure that takes an element and holds an ordinary loop over only that one.
    ParallelFor { items: Expr, at_once: Option<Expr>, work: Expr },
    /// With `name`, `while var! name = condition`: it runs as long as the value is not `none`.
    While { name: Option<Name>, condition: Expr, body: Block },
    Scope { name: Name, body: Block },
    Defer(Body),
    Assert { value: Expr, fails: Option<Type> },
    /// A widget with children. Only views contain these.
    Widget { widget: Expr, children: Block },
    Expr(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ExprKind {
    Int(String),
    Float(String),
    Str(Vec<StrPart>),
    Char(char),
    Bool(bool),
    None,
    SelfValue,
    Name(String),
    /// `.Circle`, with the enum left out.
    Variant(Name),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Tuple(Vec<Expr>),
    Member { object: Box<Expr>, name: Name, optional: bool },
    Index { object: Box<Expr>, index: Box<Expr> },
    Call { function: Box<Expr>, types: Vec<Type>, args: Vec<Arg> },
    /// Each field can be inside another one, as in `person with { address.city: "Cluj" }`.
    With { object: Box<Expr>, fields: Vec<(Vec<Name>, Expr)> },
    /// `a..<b` or `a..=b`. Only inside `[ ]` can one end be missing.
    Range { start: Option<Box<Expr>>, end: Option<Box<Expr>>, inclusive: bool },
    Unary { op: UnaryOp, value: Box<Expr> },
    Binary { op: BinaryOp, left: Box<Expr>, right: Box<Expr> },
    Try(Box<Expr>),
    /// `value ?? fallback`
    Fallback { value: Box<Expr>, fallback: Box<Expr> },
    /// `value catch fallback`
    Catch { value: Box<Expr>, fallback: Box<Expr> },
    /// `value catch e { ... }`
    CatchBlock { value: Box<Expr>, error: Name, body: Block },
    /// `types` is empty if the context gives the types of the parameters.
    Closure { params: Vec<Name>, types: Vec<Type>, body: Box<Body> },
    /// With `name`, `if var! name = condition`: `then` runs if the value is not `none`.
    If { name: Option<Name>, condition: Box<Expr>, then: Block, otherwise: Option<Box<Expr>> },
    Match { value: Box<Expr>, arms: Vec<Arm> },
    Block(Block),
    Unsafe(Block),
    /// `parallel (a, b)`. Each one is a closure around what was written.
    Parallel(Vec<Expr>),
    Return(Option<Box<Expr>>),
    Fail(Box<Expr>),
    Break,
    Continue,
}

impl Expr {
    /// Visits this expression and those inside it, but not the statements of blocks.
    pub fn visit<'e>(&'e self, look: &mut dyn FnMut(&'e Expr)) {
        look(self);
        let mut all: Vec<&'e Expr> = Vec::new();
        match &self.kind {
            ExprKind::Str(parts) => all.extend(parts.iter().filter_map(|p| if let StrPart::Expr(e) = p { Some(e) } else { None })),
            ExprKind::List(items) | ExprKind::Tuple(items) | ExprKind::Parallel(items) => all.extend(items),
            ExprKind::Map(entries) => all.extend(entries.iter().flat_map(|(k, v)| [k, v])),
            ExprKind::Member { object, .. } => all.push(object),
            ExprKind::Index { object, index } => all.extend([&**object, &**index]),
            ExprKind::Call { function, args, .. } => {
                all.push(function);
                all.extend(args.iter().map(|a| &a.value));
            }
            ExprKind::With { object, fields } => {
                all.push(object);
                all.extend(fields.iter().map(|(_, v)| v));
            }
            ExprKind::Range { start, end, .. } => all.extend([start, end].into_iter().flatten().map(|e| &**e)),
            ExprKind::Unary { value, .. } | ExprKind::Try(value) | ExprKind::Fail(value) | ExprKind::CatchBlock { value, .. } => all.push(value),
            ExprKind::Binary { left, right, .. } => all.extend([&**left, &**right]),
            ExprKind::Fallback { value, fallback } | ExprKind::Catch { value, fallback } => all.extend([&**value, &**fallback]),
            ExprKind::If { condition, otherwise, .. } => {
                all.push(condition);
                all.extend(otherwise.iter().map(|e| &**e));
            }
            ExprKind::Match { value, arms } => {
                all.push(value);
                all.extend(arms.iter().flat_map(|a| a.guard.iter().chain([&a.body])));
            }
            ExprKind::Closure { body, .. } => {
                if let Body::Expr(value) = &**body {
                    all.push(value);
                }
            }
            ExprKind::Return(value) => all.extend(value.iter().map(|e| &**e)),
            _ => {}
        }
        all.into_iter().for_each(|e| e.visit(look));
    }

    /// The path in `embed("icon.png")` or `embed_text("help.txt")`.
    pub(crate) fn embedded(&self) -> Option<&str> {
        let ExprKind::Call { function, args, types } = &self.kind else { return None };
        let (ExprKind::Name(name), [Arg { label: None, value }], []) = (&function.kind, &args[..], &types[..]) else { return None };
        let ExprKind::Str(parts) = &value.kind else { return None };
        match &parts[..] {
            [StrPart::Text(path)] if matches!(name.as_str(), "embed" | "embed_text") => Some(path),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StrPart {
    Text(String),
    Expr(Expr),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arg {
    pub label: Option<Name>,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PatternKind {
    Any,
    Name(String),
    /// `IoError e`
    Typed { ty: Type, name: Name },
    /// `.Circle(r)` or `Shape.Circle(r)`
    Variant { ty: Option<Type>, name: Name, fields: Vec<Pattern> },
    /// A number, string, character, `true`, `false` or `none`.
    Literal(Box<Expr>),
    /// `50..=100`, between two numbers.
    Range { start: Box<Expr>, end: Box<Expr>, inclusive: bool },
    Tuple(Vec<Pattern>),
    /// `Point(x, _)`
    Data { ty: Type, fields: Vec<Pattern> },
    /// `[a, b]` or `[first, ..rest, last]`
    List { before: Vec<Pattern>, rest: Option<Rest>, after: Vec<Pattern> },
}

/// `..` in a list pattern, and the name for the elements it stands for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rest {
    pub name: Option<Name>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    Not,
    Negate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    AddWrap,
    SubWrap,
    MulWrap,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
}
