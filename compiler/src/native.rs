//! Turns a checked program into LLVM's text format, which `clang` makes into machine code.
//!
//! It covers numbers, text, constants, functions, conditions, loops and `print`. Anything else is refused with a message, and
//! never compiled into something that behaves differently from the interpreter. Only what the program uses is compiled.
//!
//! Variables are places on the stack; LLVM turns them into registers. Every piece of text that an expression gives
//! carries one reference, which its user passes on or drops. `held` lists the references to drop when code is left early.

use crate::ast::*;
use crate::check::{Global, Program, library};
use crate::diag::{Diag, Span};
use crate::sources::Sources;
use crate::types::Ty;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

type Made<T = Val> = Result<T, Diag>;

/// Written for `invar_print`, which puts the reason there.
const REASON: char = '\u{1}';

const RUNTIME: &str = "\
@invar_stack_end = external global i64
declare i32 @invar_start(ptr)
declare void @invar_crash(ptr) noreturn cold
declare void @invar_print(ptr, ptr)
declare void @invar_keep(ptr)
declare void @invar_drop(ptr)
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

struct Local {
    name: String,
    ty: Ty,
    place: String,
}

/// A reference that the running code has to drop.
enum Held {
    /// In a variable, which may get another value.
    Place(String),
    Value(String),
}

struct Loop {
    next: String,
    end: String,
    /// What was held when it started.
    held: usize,
}

/// The function that is being written.
#[derive(Default)]
struct Body_ {
    /// The stack places, which all belong at the start.
    places: String,
    code: String,
    locals: Vec<Local>,
    held: Vec<Held>,
    loops: Vec<Loop>,
    result: Option<Ty>,
    /// The code so far has left, so what follows cannot run and is not written.
    ended: bool,
    /// Labels that something jumps to.
    used: HashSet<String>,
}

enum Job {
    Function(usize),
    Constant(usize),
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
    /// Whether each function was asked for.
    wanted: Vec<bool>,
    /// The type of each constant that was asked for.
    constants: HashMap<usize, Ty>,
    body: Body_,
    count: usize,
}

fn refuse<T>(span: Span, what: &str) -> Made<T> {
    Err(Diag::new(span, format!("{what} cannot be compiled to machine code yet")).help("build it without `--native`"))
}

/// How LLVM writes a type, if it can be compiled.
fn machine_type(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Int => "i64",
        Ty::Sized(name) => match name.trim_start_matches(|c: char| !c.is_ascii_digit()) {
            "8" => "i8",
            "16" => "i16",
            "32" => "i32",
            _ => "i64",
        },
        Ty::Float => "double",
        Ty::Bool => "i1",
        Ty::Char => "i32",
        Ty::Str => "ptr",
        Ty::Void => "void",
        _ => return None,
    })
}

fn known(ty: &Ty, span: Span) -> Made<&'static str> {
    machine_type(ty).map_or_else(|| refuse(span, "a value of this type"), Ok)
}

fn is_signed(ty: &Ty) -> bool {
    !matches!(ty, Ty::Sized(name) if name.starts_with('U'))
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
        wanted: vec![false; program.functions.len()],
        constants: HashMap::new(),
        body: Body_::default(),
        count: 0,
    };
    let statements = sources.modules[0].file.items.iter().filter_map(|item| if let ItemKind::Stmt(stmt) = &item.kind { Some(stmt) } else { None });
    writer.body.result = Some(Ty::Void);
    for stmt in statements {
        writer.stmt(stmt)?;
    }
    writer.give_back(Val::void());
    writer.finish("void @invar_program()");
    while let Some(job) = writer.jobs.pop() {
        match job {
            Job::Function(id) => writer.function(id)?,
            Job::Constant(id) => writer.constant(id)?,
        }
    }
    Ok(format!(
        "{RUNTIME}{}{}\ndefine i32 @main() {{\n  %code = call i32 @invar_start(ptr @invar_program)\n  ret i32 %code\n}}\n\
        attributes #0 = {{ \"disable-tail-calls\"=\"true\" }}\n",
        writer.globals, writer.functions
    ))
}

impl<'a> Writer<'a> {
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

    /// As `label`, where the code before it has always left.
    fn label_after_jump(&mut self, label: &str) {
        self.body.ended = true;
        self.label(label);
    }

    // ------------------------------------------------------------ References

    fn hold(&mut self, value: &Val) {
        if value.ty == Ty::Str {
            self.body.held.push(Held::Value(value.code.clone()));
        }
    }

    /// Takes a value that `hold` was called for, when nothing newer is held.
    fn let_go(&mut self, value: &Val) {
        if value.ty == Ty::Str {
            self.body.held.pop();
        }
    }

    fn drop_value(&mut self, value: &Val) {
        if value.ty == Ty::Str {
            self.line(format!("call void @invar_drop(ptr {})", value.code));
        }
    }

    fn keep(&mut self, value: &Val) {
        if value.ty == Ty::Str {
            self.line(format!("call void @invar_keep(ptr {})", value.code));
        }
    }

    /// Drops what came to be held after the first `size`, but remembers it for the other ways out.
    fn leave(&mut self, size: usize) {
        let held = std::mem::take(&mut self.body.held);
        for held in held[size..].iter().rev() {
            let value = match held {
                Held::Value(value) => value.clone(),
                Held::Place(place) => self.value(format!("load ptr, ptr {place}")),
            };
            self.line(format!("call void @invar_drop(ptr {value})"));
        }
        self.body.held = held;
    }

    /// Runs `work` with names of its own, and drops what they hold.
    fn scoped<T>(&mut self, work: impl FnOnce(&mut Self) -> Made<T>) -> Made<T> {
        let (locals, held) = (self.body.locals.len(), self.body.held.len());
        let result = work(self)?;
        self.leave(held);
        self.body.locals.truncate(locals);
        self.body.held.truncate(held);
        Ok(result)
    }

    /// Makes a variable, which takes over the reference.
    fn bind(&mut self, name: &str, value: &Val, span: Span) -> Made<()> {
        if value.ty == Ty::Never {
            return Ok(());
        }
        let ty = known(&value.ty, span)?;
        if ty == "void" {
            return refuse(span, "a name for nothing");
        }
        let place = self.place(ty);
        self.line(format!("store {ty} {}, ptr {place}", value.code));
        if value.ty == Ty::Str {
            self.body.held.push(Held::Place(place.clone()));
        }
        self.body.locals.push(Local { name: name.into(), ty: value.ty.clone(), place });
        Ok(())
    }

    fn local(&self, name: &str) -> Option<(Ty, String)> {
        self.body.locals.iter().rev().find(|l| l.name == name).map(|l| (l.ty.clone(), l.place.clone()))
    }

    fn load(&mut self, ty: Ty, place: &str, span: Span) -> Made {
        let code = self.value(format!("load {}, ptr {place}", known(&ty, span)?));
        let value = Val::new(ty, code);
        self.keep(&value);
        Ok(value)
    }

    // ------------------------------------------------------------ Functions and constants

    fn function(&mut self, id: usize) -> Made<()> {
        let info = &self.program.functions[id];
        let (Some(signature), Some(body)) = (&info.signature, &info.decl.body) else { return refuse(info.decl.name.span, "this function") };
        self.body.result = Some(signature.result.clone());
        let mut head = Vec::new();
        for (i, (param, written)) in signature.params.iter().zip(&info.decl.params).enumerate() {
            let value = Val::new(param.ty.clone(), format!("%a{i}"));
            head.push(format!("{} {}", known(&param.ty, written.ty.span)?, value.code));
            self.bind(&param.name, &value, written.ty.span)?;
        }
        let result = known(&signature.result, info.decl.name.span)?;
        match body {
            Body::Expr(value) => {
                let value = self.expr(value)?;
                self.give_back(value);
            }
            Body::Block(block) => {
                self.block(block, false)?;
                if signature.result == Ty::Void {
                    self.give_back(Val::void());
                }
            }
        }
        self.finish(&format!("{result} @f{id}({})", head.join(", ")));
        Ok(())
    }

    /// Returns from the function.
    fn give_back(&mut self, value: Val) {
        self.leave(0);
        match &self.body.result {
            Some(ty) if *ty != Ty::Void && value.ty != Ty::Never => {
                let ty = machine_type(ty).unwrap_or("void");
                self.line(format!("ret {ty} {}", value.code));
            }
            _ => {
                self.drop_value(&value);
                self.line("ret void");
            }
        }
        self.body.ended = true;
    }

    /// Works out a constant and remembers it.
    fn constant(&mut self, id: usize) -> Made<()> {
        let value = self.program.constants[id];
        self.line(format!("store i8 1, ptr @c{id}.state"));
        let made = self.expr(value)?;
        let ty = known(&made.ty, value.span)?;
        self.line(format!("store {ty} {}, ptr @c{id}", made.code));
        self.line(format!("store i8 2, ptr @c{id}.state"));
        self.give_back(Val::void());
        self.finish(&format!("void @c{id}.make()"));
        Ok(())
    }

    /// Reads a constant. It gets its value when it is first used.
    fn read_constant(&mut self, id: usize, name: &str, span: Span) -> Made {
        let ty = match self.constants.get(&id) {
            Some(ty) => ty.clone(),
            None => {
                let ty = self.program.constant_types.get(id).cloned().unwrap_or(Ty::Unknown);
                let written = known(&ty, span)?;
                let _ = writeln!(self.globals, "@c{id} = internal global {written} zeroinitializer\n@c{id}.state = internal global i8 0");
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
            StmtKind::Declare { ty, names, value, .. } => {
                let [name] = names.as_slice() else { return refuse(stmt.span, "a declaration of several names") };
                let declared = ty.as_ref().and_then(|ty| self.program.notes.get(&ty.span));
                let value = match (value, declared) {
                    (Some(value), _) => self.expr(value)?,
                    (None, Some(ty)) => {
                        let code = match ty {
                            Ty::Str => self.text(""),
                            Ty::Float => float(0.0),
                            _ => "0".into(),
                        };
                        Val::new(ty.clone(), code)
                    }
                    (None, None) => return refuse(stmt.span, "this declaration"),
                };
                if let Some(ty) = declared {
                    known(ty, stmt.span)?;
                }
                self.bind(&name.text, &value, name.span)
            }
            StmtKind::Assign { place, op, value } => self.assign(place, *op, value, stmt.span),
            StmtKind::While { name: None, condition, body } => {
                let (test, run, end) = (self.fresh("test"), self.fresh("run"), self.fresh("end"));
                self.label(&test);
                let condition = self.expr(condition)?;
                self.split(&condition.code, &run, &end);
                self.label_after_jump(&run);
                self.loop_body(body, &test, &end)?;
                self.jump(&test);
                self.label_after_jump(&end);
                Ok(())
            }
            StmtKind::While { .. } => refuse(stmt.span, "a condition that names its value"),
            StmtKind::For { variable: false, pattern, items, body } => self.for_range(pattern, items, body),
            StmtKind::For { .. } => refuse(stmt.span, "`for var`"),
            StmtKind::Use { .. } => refuse(stmt.span, "`use`"),
            StmtKind::Defer(_) => refuse(stmt.span, "`defer`"),
            StmtKind::Assert { .. } => refuse(stmt.span, "`assert`"),
            StmtKind::Scope { .. } => refuse(stmt.span, "a scope"),
            StmtKind::Widget { .. } => refuse(stmt.span, "a widget"),
        }
    }

    fn loop_body(&mut self, body: &'a Block, next: &str, end: &str) -> Made<()> {
        let held = self.body.held.len();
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
            if let Some(name) = name {
                let now = w.value(format!("load i64, ptr {index}"));
                w.bind(name, &Val::new(Ty::Int, now), pattern.span)?;
            }
            w.loop_body(body, &next, &done)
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

    fn assign(&mut self, place: &'a Expr, op: AssignOp, value: &'a Expr, span: Span) -> Made<()> {
        let ExprKind::Name(name) = &place.kind else { return refuse(place.span, "a change to a part of a value") };
        let new = self.expr(value)?;
        if name == "_" {
            self.drop_value(&new);
            return Ok(());
        }
        let Some((ty, place)) = self.local(name) else { return refuse(span, "this assignment") };
        if new.ty == Ty::Never {
            return Ok(());
        }
        let written = known(&ty, span)?;
        let old = self.value(format!("load {written}, ptr {place}"));
        let old = Val::new(ty, old);
        let new = match op {
            AssignOp::Set => new,
            AssignOp::Add => self.arithmetic(BinaryOp::Add, &old, &new, span)?,
            AssignOp::Sub => self.arithmetic(BinaryOp::Sub, &old, &new, span)?,
            AssignOp::Mul => self.arithmetic(BinaryOp::Mul, &old, &new, span)?,
            AssignOp::Div => self.arithmetic(BinaryOp::Div, &old, &new, span)?,
        };
        self.line(format!("store {written} {}, ptr {place}", new.code));
        self.drop_value(&old);
        Ok(())
    }

    // ------------------------------------------------------------ Expressions

    /// Runs code whose value nobody needs. Its branches may give values of different types.
    fn run(&mut self, expr: &'a Expr) -> Made<()> {
        match &expr.kind {
            ExprKind::Block(block) => self.block(block, false).map(|_| ()),
            ExprKind::If { .. } | ExprKind::Match { .. } => self.branches(expr, false).map(|_| ()),
            _ => {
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
            ExprKind::Float(text) => match self.program.notes.get(&span) {
                Some(Ty::Float) => Val::new(Ty::Float, float(text.parse().unwrap_or(f64::INFINITY))),
                _ => return refuse(span, "a `Decimal`"),
            },
            ExprKind::Char(c) => Val::new(Ty::Char, (*c as u32).to_string()),
            ExprKind::Bool(b) => Val::new(Ty::Bool, b.to_string()),
            ExprKind::Str(parts) => self.string(parts)?,
            ExprKind::Name(name) => match (self.local(name), self.program.globals.get(&span)) {
                (_, Some(Global::Constant(id))) => self.read_constant(*id, name, span)?,
                (Some((ty, place)), None) => self.load(ty, &place, span)?,
                _ => return refuse(span, &format!("`{name}` as a value")),
            },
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
            ExprKind::If { .. } | ExprKind::Match { .. } => self.branches(expr, true)?,
            ExprKind::Block(block) => self.block(block, true)?,
            ExprKind::Return(value) => {
                let value = match value {
                    Some(value) => self.expr(value)?,
                    None => Val::void(),
                };
                self.give_back(value);
                Val::never()
            }
            ExprKind::Break | ExprKind::Continue => {
                let Some(Loop { next, end, held }) = self.body.loops.last() else { return refuse(span, "this") };
                let (to, held) = (if expr.kind == ExprKind::Break { end.clone() } else { next.clone() }, *held);
                self.leave(held);
                self.jump(&to);
                Val::never()
            }
            ExprKind::Call { function, args, .. } => self.call(function, args, span)?,
            ExprKind::Member { object, name, optional: false } => self.member(object, name, None, span)?,
            ExprKind::Member { .. } => return refuse(span, "`?.`"),
            ExprKind::None => return refuse(span, "`none`"),
            ExprKind::SelfValue => return refuse(span, "`self`"),
            ExprKind::Variant(_) => return refuse(span, "a variant of an enum"),
            ExprKind::List(_) => return refuse(span, "a list or set"),
            ExprKind::Map(_) => return refuse(span, "a map"),
            ExprKind::Tuple(_) => return refuse(span, "a tuple"),
            ExprKind::Index { .. } => return refuse(span, "`[ ]` after a value"),
            ExprKind::With { .. } => return refuse(span, "`with`"),
            ExprKind::Range { .. } => return refuse(span, "a range outside `for`"),
            ExprKind::Try(_) | ExprKind::Catch { .. } | ExprKind::CatchBlock { .. } | ExprKind::Fail(_) => return refuse(span, "code that can fail"),
            ExprKind::Fallback { .. } => return refuse(span, "`??`"),
            ExprKind::Closure { .. } => return refuse(span, "a closure"),
            ExprKind::Unsafe(_) => return refuse(span, "`unsafe`"),
        };
        Ok(if self.body.ended { Val::never() } else { value })
    }

    fn number(&mut self, text: &str, negative: bool, span: Span) -> Made {
        let sign = if negative { "-" } else { "" };
        match self.program.notes.get(&span) {
            Some(Ty::Float) => match text.parse::<f64>() {
                Ok(n) => Ok(Val::new(Ty::Float, float(if negative { -n } else { n }))),
                Err(_) => refuse(span, "this number"),
            },
            Some(ty) if ty.is_whole() => match text.parse::<u64>() {
                Ok(n) => Ok(Val::new(ty.clone(), format!("{sign}{n}"))),
                Err(_) => refuse(span, "this number"),
            },
            _ => refuse(span, "a `Decimal`"),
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
                    self.show(value, span)?
                }
            };
            self.hold(&text);
            made.push(text);
        }
        for text in made.iter().rev() {
            self.let_go(text);
        }
        let count = made.len();
        let list = self.place(&format!("[{count} x ptr]"));
        for (i, text) in made.iter().enumerate() {
            let place = self.value(format!("getelementptr [{count} x ptr], ptr {list}, i64 0, i64 {i}"));
            self.line(format!("store ptr {}, ptr {place}", text.code));
        }
        let result = self.value(format!("call ptr @invar_join(ptr {list}, i64 {count})"));
        for text in &made {
            self.drop_value(text);
        }
        Ok(Val::new(Ty::Str, result))
    }

    /// A value as text.
    fn show(&mut self, value: Val, span: Span) -> Made {
        let code = match &value.ty {
            Ty::Str => return Ok(value),
            // The code that follows cannot run.
            Ty::Never => return Ok(Val::new(Ty::Str, "null")),
            Ty::Int | Ty::Sized(_) => {
                let signed = is_signed(&value.ty);
                let wide = match known(&value.ty, span)? {
                    "i64" => value.code,
                    narrow => self.value(format!("{} {narrow} {} to i64", if signed { "sext" } else { "zext" }, value.code)),
                };
                format!("call ptr @invar_show_{}(i64 {wide})", if signed { "int" } else { "unsigned" })
            }
            Ty::Float => format!("call ptr @invar_show_float(double {})", value.code),
            Ty::Bool => format!("call ptr @invar_show_bool(i1 zeroext {})", value.code),
            Ty::Char => format!("call ptr @invar_show_char(i32 {})", value.code),
            _ => return refuse(span, "a value of this type"),
        };
        Ok(Val::new(Ty::Str, self.value(code)))
    }

    /// `==`, `<` and so on. The operands still have to be dropped.
    fn compare(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        let (equal, float, word) = match op {
            BinaryOp::Equal => (true, "oeq", "eq"),
            // True for the `Float` that is not a number, which equals nothing.
            BinaryOp::NotEqual => (true, "une", "ne"),
            BinaryOp::Less => (false, "olt", "lt"),
            BinaryOp::LessEqual => (false, "ole", "le"),
            BinaryOp::Greater => (false, "ogt", "gt"),
            _ => (false, "oge", "ge"),
        };
        if a.ty == Ty::Never || b.ty == Ty::Never {
            return Ok(Val::never());
        }
        let ty = known(&a.ty, span)?;
        let sign = match &a.ty {
            _ if equal => "",
            Ty::Int | Ty::Sized(_) if is_signed(&a.ty) => "s",
            Ty::Str => "s",
            _ => "u",
        };
        let code = match a.ty {
            Ty::Float => format!("fcmp {float} double {}, {}", a.code, b.code),
            Ty::Str => {
                let order = self.value(format!("call i32 @invar_compare(ptr {}, ptr {})", a.code, b.code));
                format!("icmp {sign}{word} i32 {order}, 0")
            }
            _ => format!("icmp {sign}{word} {ty} {}, {}", a.code, b.code),
        };
        Ok(Val::new(Ty::Bool, self.value(code)))
    }

    /// `+`, `-` and so on. Results that do not fit stop the program.
    fn arithmetic(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        use BinaryOp::*;
        if a.ty == Ty::Never || b.ty == Ty::Never {
            return Ok(Val::never());
        }
        let (ty, x, y) = (known(&a.ty, span)?, &a.code, &b.code);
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

    /// `if` and `match`. Without `wanted`, the values of the branches are dropped.
    fn branches(&mut self, expr: &'a Expr, wanted: bool) -> Made {
        let done = self.fresh("done");
        let mut result = None;
        match &expr.kind {
            ExprKind::If { name: Some(_), .. } => return refuse(expr.span, "a condition that names its value"),
            ExprKind::If { name: None, condition, then, otherwise } => {
                let (yes, no) = (self.fresh("yes"), self.fresh("no"));
                let condition = self.expr(condition)?;
                self.split(&condition.code, &yes, &no);
                self.label_after_jump(&yes);
                let value = self.block(then, wanted)?;
                self.end_branch(value, &mut result, &done, expr.span)?;
                self.label_after_jump(&no);
                if let Some(otherwise) = otherwise {
                    self.branch(otherwise, wanted, &mut result, &done)?;
                }
            }
            ExprKind::Match { value, arms } => {
                let span = value.span;
                let value = self.expr(value)?;
                if value.ty == Ty::Never {
                    return Ok(value);
                }
                known(&value.ty, span)?;
                self.hold(&value);
                for arm in arms {
                    let next = self.fresh("next");
                    self.scoped(|w| {
                        let held = w.body.held.len();
                        w.pattern(&arm.pattern, &value, &next)?;
                        if let Some(guard) = &arm.guard {
                            let guard = w.expr(guard)?;
                            let (yes, no) = (w.fresh("yes"), w.fresh("no"));
                            w.split(&guard.code, &yes, &no);
                            w.label_after_jump(&no);
                            // The name in the pattern holds a reference.
                            w.leave(held);
                            w.jump(&next);
                            w.label_after_jump(&yes);
                        }
                        // Jumps to `done` only after the names of this arm are gone.
                        let made = if wanted { w.expr(&arm.body)? } else { w.run(&arm.body).map(|()| Val::void())? };
                        Ok(if w.body.ended { Val::never() } else { made })
                    })
                    .and_then(|made| self.end_branch(made, &mut result, &done, arm.body.span))?;
                    self.label_after_jump(&next);
                }
                let message = self.message(expr.span, "no case matches; this is a bug in Invar");
                self.line(format!("call void @invar_crash(ptr {message})"));
                self.line("unreachable");
                self.body.ended = true;
                self.label_after_jump(&done);
                self.let_go(&value);
                self.drop_value(&value);
                return self.branch_result(result, expr.span);
            }
            _ => return refuse(expr.span, "this"),
        }
        self.label(&done);
        self.branch_result(result, expr.span)
    }

    fn branch(&mut self, expr: &'a Expr, wanted: bool, result: &mut Option<(Ty, String)>, done: &str) -> Made<()> {
        let value = if wanted { self.expr(expr)? } else { self.run(expr).map(|()| Val::void())? };
        self.end_branch(value, result, done, expr.span)
    }

    /// Puts the value of a branch where all branches put theirs, and goes on after them.
    fn end_branch(&mut self, value: Val, result: &mut Option<(Ty, String)>, done: &str, span: Span) -> Made<()> {
        if !matches!(value.ty, Ty::Void | Ty::Never) {
            let ty = known(&value.ty, span)?;
            let (_, place) = result.get_or_insert_with(|| (value.ty.clone(), self.place(ty)));
            let line = format!("store {ty} {}, ptr {place}", value.code);
            self.line(line);
        }
        self.jump(done);
        Ok(())
    }

    fn branch_result(&mut self, result: Option<(Ty, String)>, span: Span) -> Made {
        match result {
            _ if self.body.ended => Ok(Val::never()),
            Some((ty, place)) => {
                let code = self.value(format!("load {}, ptr {place}", known(&ty, span)?));
                Ok(Val::new(ty, code))
            }
            None => Ok(Val::void()),
        }
    }

    /// Goes on if the value fits, and otherwise jumps to `next`.
    fn pattern(&mut self, pattern: &'a Pattern, value: &Val, next: &str) -> Made<()> {
        let mut tests = Vec::new();
        match &pattern.kind {
            PatternKind::Any => {}
            PatternKind::Name(name) => {
                self.keep(value);
                self.bind(name, value, pattern.span)?;
            }
            PatternKind::Literal(literal) => tests.push((BinaryOp::Equal, &**literal)),
            PatternKind::Range { start, end, inclusive } => {
                tests.push((BinaryOp::GreaterEqual, &**start));
                tests.push((if *inclusive { BinaryOp::LessEqual } else { BinaryOp::Less }, &**end));
            }
            _ => return refuse(pattern.span, "this pattern"),
        }
        for (op, literal) in tests {
            // Nothing needs dropping here: a literal is part of the program.
            let literal = self.expr(literal)?;
            let fits = self.compare(op, value, &literal, pattern.span)?;
            let yes = self.fresh("fits");
            self.split(&fits.code, &yes, next);
            self.label_after_jump(&yes);
        }
        Ok(())
    }

    // ------------------------------------------------------------ Calls

    /// Works out arguments in the order they are written. Each goes to the place of its parameter.
    fn args(&mut self, args: &'a [Arg], params: &'a [Param], defaults: bool) -> Made<Option<Vec<Val>>> {
        let mut out: Vec<Option<Val>> = vec![None; params.len()];
        let held = self.body.held.len();
        for (i, arg) in args.iter().enumerate() {
            let place = match &arg.label {
                Some(label) => params.iter().position(|p| p.name.text == label.text),
                None => Some(i),
            };
            let value = self.expr(&arg.value)?;
            self.hold(&value);
            match place.and_then(|i| out.get_mut(i)) {
                Some(place) => *place = Some(value),
                None => return refuse(arg.value.span, "this argument"),
            }
        }
        for (place, param) in out.iter_mut().zip(params) {
            if let (None, Some(default), true) = (&place, &param.default, defaults) {
                // It sees none of the names here.
                let locals = std::mem::take(&mut self.body.locals);
                let value = self.expr(default);
                self.body.locals = locals;
                let value = value?;
                self.hold(&value);
                *place = Some(value);
            }
        }
        self.body.held.truncate(held);
        Ok(if self.body.ended { None } else { Some(out.into_iter().flatten().collect()) })
    }

    fn call(&mut self, function: &'a Expr, args: &'a [Arg], span: Span) -> Made {
        let name = match &function.kind {
            ExprKind::Member { object, name, optional: false } => return self.member(object, name, Some(args), span),
            ExprKind::Member { .. } => return refuse(span, "`?.`"),
            ExprKind::Name(name) if self.local(name).is_none() => name,
            _ => return refuse(span, "a call to a function in a variable"),
        };
        match self.program.globals.get(&function.span) {
            Some(Global::Function(id)) => return self.call_declared(*id, args, span),
            Some(_) => return refuse(span, "a value of this type"),
            None => {}
        }
        let Some(declared) = library("Global", name).filter(|_| name == "print") else { return refuse(span, &format!("`{name}`")) };
        let Some(args) = self.args(args, &declared.params, false)? else { return Ok(Val::never()) };
        let problem = self.message(span, format!("cannot write the output: {REASON}"));
        self.line(format!("call void @invar_print(ptr {}, ptr {problem})", args[0].code));
        self.drop_value(&args[0]);
        Ok(Val::void())
    }

    fn call_declared(&mut self, id: usize, args: &'a [Arg], span: Span) -> Made {
        let info = &self.program.functions[id];
        let Some(signature) = &info.signature else { return refuse(span, "this function") };
        if info.foreign.is_some() {
            return refuse(span, "a call to C");
        }
        if !signature.generics.is_empty() {
            return refuse(span, "a generic function");
        }
        if !signature.fails.is_empty() {
            return refuse(span, "a function that can fail");
        }
        let result = known(&signature.result, span)?;
        if !std::mem::replace(&mut self.wanted[id], true) {
            self.jobs.push(Job::Function(id));
        }
        let Some(values) = self.args(args, &info.decl.params, true)? else { return Ok(Val::never()) };
        let here = self.value("call ptr @llvm.frameaddress.p0(i32 0)");
        let here = self.value(format!("ptrtoint ptr {here} to i64"));
        let end = self.value("load i64, ptr @invar_stack_end");
        let deep = self.value(format!("icmp ult i64 {here}, {end}"));
        self.crash_if(&deep, span, "functions call each other too deeply; is there an end to it?");
        let mut list = Vec::new();
        for value in &values {
            list.push(format!("{} {}", known(&value.ty, span)?, value.code));
        }
        let call = format!("call {result} @f{id}({})", list.join(", "));
        if signature.result == Ty::Void {
            self.line(call);
            return Ok(Val::void());
        }
        Ok(Val::new(signature.result.clone(), self.value(call)))
    }

    /// A property or function of a value, or of a type such as `Int`.
    fn member(&mut self, object: &'a Expr, name: &'a Name, args: Option<&'a [Arg]>, span: Span) -> Made {
        if let ExprKind::Name(first) = &object.kind
            && self.local(first).is_none()
            && !matches!(self.program.globals.get(&object.span), Some(Global::Constant(_)))
        {
            let ty = if first == "Int" { Some(Ty::Int) } else { crate::types::SIZED.iter().find(|(n, ..)| n == first).map(|(n, ..)| Ty::Sized(n)) };
            return match (ty.as_ref().and_then(Ty::range), ty, name.text.as_str(), args) {
                (Some((low, _)), Some(ty), "min", None) => Ok(Val::new(ty, low.to_string())),
                (Some((_, high)), Some(ty), "max", None) => Ok(Val::new(ty, high.to_string())),
                _ => refuse(span, &format!("`{first}.{}`", name.text)),
            };
        }
        if self.program.targets.contains_key(&name.span) {
            return refuse(name.span, "a function or property of your own types");
        }
        let value = self.expr(object)?;
        let group = match value.ty {
            Ty::Never => return Ok(value),
            Ty::Str => "Text",
            Ty::Int | Ty::Sized(_) => "Whole",
            _ => return refuse(name.span, &format!("`{}`", name.text)),
        };
        let Some(declared) = library(group, &name.text) else { return refuse(name.span, &format!("`{}`", name.text)) };
        let result = match name.text.as_str() {
            "length" => Ty::Int,
            "is_empty" | "is_blank" | "contains" | "starts_with" | "ends_with" => Ty::Bool,
            "lowercase" | "uppercase" | "trim" | "replace" => Ty::Str,
            "to_float" => Ty::Float,
            _ => return refuse(name.span, &format!("`{}`", name.text)),
        };
        if args.is_none() != crate::check::has_attribute(declared, "property") {
            return refuse(span, "a function as a value");
        }
        self.hold(&value);
        let args = self.args(args.unwrap_or(&[]), &declared.params, false)?;
        self.let_go(&value);
        let Some(args) = args else { return Ok(Val::never()) };
        if group == "Whole" {
            let word = if is_signed(&value.ty) { "sitofp" } else { "uitofp" };
            let ty = known(&value.ty, span)?;
            return Ok(Val::new(result, self.value(format!("{word} {ty} {} to double", value.code))));
        }
        if name.text == "replace" {
            let empty = self.value(format!("call zeroext i1 @invar_is_empty(ptr {})", args[0].code));
            self.crash_if(&empty, span, "`replace` cannot look for empty text");
        }
        let all: Vec<&Val> = std::iter::once(&value).chain(&args).collect();
        let list = all.iter().map(|v| format!("ptr {}", v.code)).collect::<Vec<_>>().join(", ");
        let ty = if result == Ty::Bool { "zeroext i1" } else { known(&result, span)? };
        let code = self.value(format!("call {ty} @invar_{}({list})", name.text));
        for value in all {
            self.drop_value(value);
        }
        Ok(Val::new(result, code))
    }
}
