//! Turns a checked program into LLVM's text format, which `clang` makes into machine code.
//!
//! It covers numbers, text, `data`, enums, optionals, errors, constants, functions, conditions, loops and a little of the
//! library. Anything else is refused with a message, and never compiled into something that behaves differently from the
//! interpreter. Only what the program uses is compiled.
//!
//! Variables are places on the stack; LLVM turns them into registers. Every text or object that an expression gives
//! carries one reference, which its user passes on or drops. `held` lists the references to drop when code is left early.
//!
//! - A value of `data` or an enum is an object. It starts with a counter and a pointer to its kind, which knows the type.
//!   So an error that can have one of several types looks the same as an error of one type.
//! - `T?` is a pointer that can be null, or else a pair: whether there is a value, and the value.
//! - A function that can fail returns a pair: the error, which is null if all went well, and the result.

use crate::ast::*;
use crate::check::{Global, ParamInfo, Program, Target, TypeKindInfo, library};
use crate::diag::{Diag, Span};
use crate::sources::Sources;
use crate::types::Ty;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

type Made<T = Val> = Result<T, Diag>;

/// Where `invar_print` puts the reason, and `invar_fail` the error.
const REASON: char = '\u{1}';

const RUNTIME: &str = "\
@invar_stack_end = external global i64
declare i32 @invar_start(ptr)
declare void @invar_crash(ptr) noreturn cold
declare void @invar_print(ptr, ptr)
declare void @invar_keep(ptr)
declare void @invar_drop(ptr)
declare void @invar_fail(ptr, ptr) noreturn cold
declare ptr @invar_make_object(ptr)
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

struct Local {
    name: String,
    ty: Ty,
    place: String,
}

/// A reference that the running code has to drop.
#[derive(Clone)]
struct Held {
    code: String,
    /// In a variable, which may get another value.
    in_place: bool,
    /// The function that drops it.
    drop: &'static str,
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
struct Body_ {
    /// The stack places, which all belong at the start.
    places: String,
    code: String,
    locals: Vec<Local>,
    held: Vec<Held>,
    loops: Vec<Loop>,
    handlers: Vec<Handler>,
    chains: Vec<Chain>,
    /// The type of `self`, and where it is.
    this: Option<(Ty, String)>,
    result: Option<Ty>,
    outcome: Outcome,
    /// The code so far has left, so what follows cannot run and is not written.
    ended: bool,
    /// Labels that something jumps to.
    used: HashSet<String>,
}

enum Job {
    Function(usize),
    Constant(usize),
    /// A computed property: its place among the attached members.
    Computed(usize, usize),
    /// The functions of a kind of object: a type and its variant.
    Kind(usize, usize),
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
    /// The type of each constant that was asked for.
    constants: HashMap<usize, Ty>,
    body: Body_,
    count: usize,
}

fn refuse<T>(span: Span, what: &str) -> Made<T> {
    Err(Diag::new(span, format!("{what} cannot be compiled to machine code yet")).help("build it without `--native`"))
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
        wanted: HashSet::new(),
        headers: HashMap::new(),
        constants: HashMap::new(),
        body: Body_::default(),
        count: 0,
    };
    for item in sources.modules.iter().flat_map(|m| &m.file.items) {
        let (name, headers): (_, Vec<&[Param]>) = match &item.kind {
            ItemKind::Data(decl) => (&decl.name, vec![&decl.header]),
            ItemKind::Enum { name, variants, .. } => (name, variants.iter().map(|v| v.fields.as_slice()).collect()),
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
    while let Some(job) = writer.jobs.pop() {
        match job {
            Job::Function(id) => writer.function(id)?,
            Job::Constant(id) => writer.constant(id)?,
            Job::Computed(attached, i) => writer.computed(attached, i)?,
            Job::Kind(id, variant) => writer.kind(id, variant)?,
        }
    }
    Ok(format!(
        "{RUNTIME}{}{}\ndefine i32 @main() {{\n  %code = call i32 @invar_start(ptr @invar_program)\n  ret i32 %code\n}}\n\
        attributes #0 = {{ \"disable-tail-calls\"=\"true\" }}\n",
        writer.globals, writer.functions
    ))
}

impl<'a> Writer<'a> {
    // ------------------------------------------------------------ Types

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
            Ty::Float => "double",
            Ty::Bool => "i1",
            Ty::Char => "i32",
            Ty::Str | Ty::Errors(_) => "ptr",
            Ty::Void => "void",
            Ty::Named(id) => match self.program.types[id] {
                crate::check::TypeInfo { kind: TypeKindInfo::Data(_) | TypeKindInfo::Enum(_), foreign: None, .. } => "ptr",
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
            Ty::Str => Some("invar_drop"),
            Ty::Optional(inner) => self.dropper(&inner),
            Ty::Errors(_) | Ty::Named(_) => Some("invar_drop_object"),
            _ => None,
        }
    }

    fn fields(&self, id: usize, variant: usize) -> &'a [ParamInfo] {
        match &self.program.types[id].kind {
            TypeKindInfo::Data(fields) => fields,
            TypeKindInfo::Enum(all) => &all[variant].1,
            _ => &[],
        }
    }

    /// How LLVM writes an object with its fields.
    fn object_type(&self, id: usize, variant: usize, span: Span) -> Made<String> {
        let mut out = "{ i64, ptr".to_string();
        for field in self.fields(id, variant) {
            let _ = write!(out, ", {}", self.known(&field.ty, span)?);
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
        let layout = self.object_type(id, variant, span)?;
        let object = self.value(format!("call ptr @invar_make_object(ptr {kind})"));
        for (i, value) in values.iter().enumerate() {
            let place = self.value(format!("getelementptr {layout}, ptr {object}, i64 0, i32 {}", i + 2));
            let ty = self.known(&value.ty, span)?;
            self.line(format!("store {ty} {}, ptr {place}", value.code));
        }
        Ok(Val::new(ty, object))
    }

    /// Reads a field, without a reference of its own.
    fn field(&mut self, object: &str, id: usize, variant: usize, i: usize, span: Span) -> Made {
        let layout = self.object_type(id, variant, span)?;
        let ty = self.fields(id, variant)[i].ty.clone();
        let place = self.value(format!("getelementptr {layout}, ptr {object}, i64 0, i32 {}", i + 2));
        let code = self.value(format!("load {}, ptr {place}", self.known(&ty, span)?));
        Ok(Val::new(ty, code))
    }

    /// Writes what the runtime has to know about a kind of object.
    fn kind(&mut self, id: usize, variant: usize) -> Made<()> {
        let span = Span::default();
        let (name, layout, fields) = (format!("@k{id}.{variant}"), self.object_type(id, variant, span)?, self.fields(id, variant));
        let size = format!("ptrtoint (ptr getelementptr ({layout}, ptr null, i32 1) to i64)");
        let _ = writeln!(self.globals, "{name} = internal constant {{ ptr, ptr, ptr, i64, i64 }} {{ ptr {name}.drop, ptr {name}.show, ptr {name}.equal, i64 {size}, i64 {id} }}");
        if fields.is_empty() {
            let _ = writeln!(self.globals, "{name}.only = internal constant {{ i64, ptr }} {{ i64 -1, ptr {name} }}");
        }

        for i in 0..fields.len() {
            if self.dropper(&fields[i].ty).is_some() {
                let value = self.field("%a", id, variant, i, span)?;
                self.drop_value(&value);
            }
        }
        self.line("ret void");
        self.body.ended = true;
        self.finish(&format!("void {name}.drop(ptr %a)"));

        let info = &self.program.types[id];
        let (title, named) = match &info.kind {
            TypeKindInfo::Enum(all) => (&all[variant].0, false),
            _ => (&info.name, true),
        };
        let mut parts = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let before = match (i, named) {
                (0, false) => format!("{title}("),
                (0, true) => format!("{title}({}: ", field.name),
                (_, false) => ", ".into(),
                (_, true) => format!(", {}: ", field.name),
            };
            parts.push(Val::new(Ty::Str, self.text(&before)));
            let value = self.field("%a", id, variant, i, span)?;
            self.keep(&value);
            parts.push(self.show(value, true, span)?);
        }
        parts.push(Val::new(Ty::Str, self.text(if fields.is_empty() { title } else { ")" })));
        let text = self.join_text(&parts);
        self.line(format!("ret ptr {text}"));
        self.body.ended = true;
        self.finish(&format!("ptr {name}.show(ptr %a)"));

        let differ = self.fresh("differ");
        for i in 0..fields.len() {
            let (a, b) = (self.field("%a", id, variant, i, span)?, self.field("%b", id, variant, i, span)?);
            let same = self.equal(&a, &b, span)?;
            let next = self.fresh("same");
            self.split(&same, &next, &differ);
            self.label_after_jump(&next);
        }
        self.line("ret i1 true");
        self.label_after_jump(&differ);
        self.line("ret i1 false");
        self.body.ended = true;
        self.finish(&format!("zeroext i1 {name}.equal(ptr %a, ptr %b)"));
        Ok(())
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
            (Ty::Optional(_), Ty::Optional(_)) => refuse(span, "this conversion"),
            (_, Ty::Optional(inner)) => {
                let value = self.convert(value, inner, span)?;
                if ty == "ptr" {
                    return Ok(Val::new(to.clone(), value.code));
                }
                let inner = self.known(inner, span)?;
                Ok(Val::new(to.clone(), self.value(format!("insertvalue {ty} {{ i1 true, {inner} undef }}, {inner} {}, 1", value.code))))
            }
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
        if let Some(drop) = self.dropper(&value.ty) {
            self.body.held.push(Held { code: value.code.clone(), in_place: false, drop });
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
    fn leave(&mut self, size: usize) {
        for Held { code, in_place, drop } in self.body.held[size..].to_vec().into_iter().rev() {
            let code = if in_place { self.value(format!("load ptr, ptr {code}")) } else { code };
            self.line(format!("call void @{drop}(ptr {code})"));
        }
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
        let ty = self.known(&value.ty, span)?;
        if ty == "void" {
            return refuse(span, "a name for nothing");
        }
        let place = self.place(&ty);
        self.line(format!("store {ty} {}, ptr {place}", value.code));
        self.hold_place(&value.ty, &place);
        self.body.locals.push(Local { name: name.into(), ty: value.ty.clone(), place });
        Ok(())
    }

    fn hold_place(&mut self, ty: &Ty, place: &str) {
        if let Some(drop) = self.dropper(ty) {
            self.body.held.push(Held { code: place.into(), in_place: true, drop });
        }
    }

    fn local(&self, name: &str) -> Option<(Ty, String)> {
        self.body.locals.iter().rev().find(|l| l.name == name).map(|l| (l.ty.clone(), l.place.clone()))
    }

    fn load(&mut self, ty: Ty, place: &str, span: Span) -> Made {
        let code = self.value(format!("load {}, ptr {place}", self.known(&ty, span)?));
        let value = Val::new(ty, code);
        self.keep(&value);
        Ok(value)
    }

    // ------------------------------------------------------------ Functions and constants

    fn function(&mut self, id: usize) -> Made<()> {
        let info = &self.program.functions[id];
        let (Some(signature), Some(body)) = (&info.signature, &info.decl.body) else { return refuse(info.decl.name.span, "this function") };
        let at = info.decl.name.span;
        self.body.result = Some(signature.result.clone());
        self.body.outcome = if signature.fails.is_empty() { Outcome::Never } else { Outcome::Returned };
        let mut head = Vec::new();
        if let Some(ty) = &info.owner {
            head.push(self.take_self(ty, at)?);
        }
        for (i, (param, written)) in signature.params.iter().zip(&info.decl.params).enumerate() {
            let value = Val::new(param.ty.clone(), format!("%a{i}"));
            head.push(format!("{} {}", self.known(&param.ty, written.ty.span)?, value.code));
            self.bind(&param.name, &value, written.ty.span)?;
        }
        let result = self.result_type(&signature.result, !signature.fails.is_empty(), at)?;
        match body {
            Body::Expr(value) => {
                let span = value.span;
                let value = self.expr(value)?;
                self.give_back(value, span)?;
            }
            Body::Block(block) => {
                self.block(block, false)?;
                if matches!(signature.result, Ty::Void | Ty::Never) {
                    self.give_back(Val::void(), at)?;
                }
            }
        }
        self.finish(&format!("{result} @f{id}({})", head.join(", ")));
        Ok(())
    }

    /// Writes the parameter for `self`, which takes over the reference.
    fn take_self(&mut self, ty: &Ty, span: Span) -> Made<String> {
        let written = self.known(ty, span)?;
        let place = self.place(&written);
        self.line(format!("store {written} %self, ptr {place}"));
        self.hold_place(ty, &place);
        self.body.this = Some((ty.clone(), place));
        Ok(format!("{written} %self"))
    }

    fn computed(&mut self, attached: usize, i: usize) -> Made<()> {
        let owner = &self.program.attached[attached];
        let computed = &owner.computed[i];
        self.body.result = Some(computed.ty.clone());
        let head = self.take_self(&owner.ty, computed.name.span)?;
        let result = self.known(&computed.ty, computed.name.span)?;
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
            self.leave(0);
            self.line(if fails { "ret ptr null" } else { "ret void" });
        } else {
            let value = self.convert(value, &result, span)?;
            self.leave(0);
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
        match self.body.outcome {
            _ if self.body.ended => {}
            Outcome::Never => return refuse(span, "an error here"),
            Outcome::Ends => {
                let error = self.show(error, false, span)?;
                let problem = self.message(span, format!("the program failed with {REASON}"));
                self.line(format!("call void @invar_fail(ptr {}, ptr {problem})", error.code));
                self.line("unreachable");
            }
            Outcome::Returned => {
                self.leave(0);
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
        self.leave(held);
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
        let made = self.expr(value)?;
        let wanted = self.program.constant_types.get(id).cloned().unwrap_or(Ty::Unknown);
        let made = self.convert(made, &wanted, value.span)?;
        let ty = self.known(&wanted, value.span)?;
        self.line(format!("store {ty} {}, ptr @c{id}", made.code));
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
                    (Some(value), None) => self.expr(value)?,
                    (Some(value), Some(ty)) => {
                        let span = value.span;
                        let value = self.expr(value)?;
                        self.convert(value, ty, span)?
                    }
                    (None, Some(Ty::Optional(_))) => self.none(declared.unwrap_or(&Ty::Unknown), stmt.span)?,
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
                    self.known(ty, stmt.span)?;
                }
                self.bind(&name.text, &value, name.span)
            }
            StmtKind::Assign { place, op, value } => self.assign(place, *op, value, stmt.span),
            StmtKind::While { name, condition, body } => {
                let (test, run, end) = (self.fresh("test"), self.fresh("run"), self.fresh("end"));
                self.label(&test);
                self.scoped(|w| {
                    let held = w.body.held.len();
                    w.condition(name, condition, &run, &end)?;
                    w.loop_body(body, &test, &end, held)
                })?;
                self.jump(&test);
                self.label_after_jump(&end);
                Ok(())
            }
            StmtKind::For { variable: false, pattern, items, body } => self.for_range(pattern, items, body),
            StmtKind::For { .. } => refuse(stmt.span, "`for var`"),
            StmtKind::Use { .. } => refuse(stmt.span, "`use`"),
            StmtKind::Defer(_) => refuse(stmt.span, "`defer`"),
            StmtKind::Assert { .. } => refuse(stmt.span, "`assert`"),
            StmtKind::Scope { .. } => refuse(stmt.span, "a scope"),
            StmtKind::Widget { .. } => refuse(stmt.span, "a widget"),
        }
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
        let written = self.known(&ty, span)?;
        let old = self.value(format!("load {written}, ptr {place}"));
        let old = Val::new(ty.clone(), old);
        let op = match op {
            AssignOp::Set => None,
            AssignOp::Add => Some(BinaryOp::Add),
            AssignOp::Sub => Some(BinaryOp::Sub),
            AssignOp::Mul => Some(BinaryOp::Mul),
            AssignOp::Div => Some(BinaryOp::Div),
        };
        let new = match op {
            None => new,
            Some(op) => {
                let old = self.unwrap(&old, span)?;
                self.arithmetic(op, &old, &new, span)?
            }
        };
        let new = self.convert(new, &ty, span)?;
        self.line(format!("store {written} {}, ptr {place}", new.code));
        self.drop_value(&old);
        Ok(())
    }

    // ------------------------------------------------------------ Expressions

    /// Runs code whose value nobody needs. Its branches may give values of different types.
    fn run(&mut self, expr: &'a Expr) -> Made<()> {
        match &expr.kind {
            ExprKind::Block(block) => self.block(block, false).map(|_| ()),
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Fallback { .. } | ExprKind::Catch { .. } | ExprKind::CatchBlock { .. } => self.branches(expr, false).map(|_| ()),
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
            ExprKind::Name(name) => {
                let value = match (self.local(name), self.program.globals.get(&span)) {
                    (_, Some(Global::Constant(id))) => self.read_constant(*id, name, span)?,
                    (Some((ty, place)), None) => self.load(ty, &place, span)?,
                    (None, None) if self.body.this.is_some() => {
                        let this = self.this(span)?;
                        self.part(this, name, span)?
                    }
                    _ => return refuse(span, &format!("`{name}` as a value")),
                };
                // It was checked against `none` before.
                match self.program.values.get(&span) {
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
                let Some(Loop { next, end, held }) = self.body.loops.last() else { return refuse(span, "this") };
                let (to, held) = (if expr.kind == ExprKind::Break { end.clone() } else { next.clone() }, *held);
                self.leave(held);
                self.jump(&to);
                Val::never()
            }
            ExprKind::Call { .. } | ExprKind::Member { .. } => self.chain(expr)?,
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
            ExprKind::List(_) => return refuse(span, "a list or set"),
            ExprKind::Map(_) => return refuse(span, "a map"),
            ExprKind::Tuple(_) => return refuse(span, "a tuple"),
            ExprKind::Index { .. } => return refuse(span, "`[ ]` after a value"),
            ExprKind::Range { .. } => return refuse(span, "a range outside `for`"),
            ExprKind::Closure { .. } => return refuse(span, "a closure"),
            ExprKind::Unsafe(_) => return refuse(span, "`unsafe`"),
        };
        Ok(if self.body.ended { Val::never() } else { value })
    }

    fn this(&mut self, span: Span) -> Made {
        match self.body.this.clone() {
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
                    let value = self.field(&old.code, id, 0, i, span)?;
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
        match self.program.notes.get(&span).map(Ty::present) {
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
            Ty::Named(_) | Ty::Errors(_) => {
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
            Ty::Int | Ty::Sized(_) => {
                let signed = is_signed(&value.ty);
                let wide = match self.known(&value.ty, span)?.as_str() {
                    "i64" => value.code,
                    narrow => self.value(format!("{} {narrow} {} to i64", if signed { "sext" } else { "zext" }, value.code)),
                };
                format!("call ptr @invar_show_{}(i64 {wide})", if signed { "int" } else { "unsigned" })
            }
            Ty::Float => format!("call ptr @invar_show_float(double {})", value.code),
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
            Ty::Int | Ty::Sized(_) if is_signed(&a.ty) => format!("icmp s{word} {ty} {}, {}", a.code, b.code),
            Ty::Sized(_) | Ty::Char => format!("icmp u{word} {ty} {}, {}", a.code, b.code),
            _ => return refuse(span, "this comparison"),
        };
        Ok(Val::new(Ty::Bool, self.value(code)))
    }

    /// `+`, `-` and so on. Results that do not fit stop the program.
    fn arithmetic(&mut self, op: BinaryOp, a: &Val, b: &Val, span: Span) -> Made {
        use BinaryOp::*;
        if a.ty == Ty::Never || b.ty == Ty::Never {
            return Ok(Val::never());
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
        let ty = self.program.values.get(&span).cloned().unwrap_or(Ty::Void);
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
                let ty = self.program.values.get(&error.span).cloned().unwrap_or(Ty::Unknown);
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
                            w.go_on_if(&guard.code, &next, held);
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
    fn go_on_if(&mut self, condition: &str, next: &str, held: usize) {
        let (yes, no) = (self.fresh("fits"), self.fresh("not"));
        self.split(condition, &yes, &no);
        self.label_after_jump(&no);
        self.leave(held);
        self.jump(next);
        self.label_after_jump(&yes);
    }

    /// Goes on if the value fits, and otherwise jumps to `next`. Names in the pattern get references of their own.
    fn pattern(&mut self, pattern: &'a Pattern, value: &Val, next: &str, held: usize) -> Made<()> {
        let span = pattern.span;
        if value.ty.is_optional() && !matches!(pattern.kind, PatternKind::Any | PatternKind::Name(_)) {
            let present = self.is_present(value, span)?;
            if matches!(&pattern.kind, PatternKind::Literal(literal) if literal.kind == ExprKind::None) {
                let absent = self.value(format!("xor i1 {present}, true"));
                self.go_on_if(&absent, next, held);
                return Ok(());
            }
            self.go_on_if(&present, next, held);
            let value = self.unwrap(value, span)?;
            return self.pattern(pattern, &value, next, held);
        }
        let mut tests = Vec::new();
        match &pattern.kind {
            PatternKind::Any => {}
            PatternKind::Name(name) => {
                // After a case for `none`, the name has a value.
                let value = match self.program.values.get(&span) {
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
                let Some(wanted) = self.program.notes.get(&ty.span) else { return refuse(span, "this pattern") };
                self.has_type(value, wanted, next, held, span)?;
                self.keep(value);
                self.bind(&name.text, &Val::new(wanted.clone(), value.code.clone()), span)?;
            }
            PatternKind::Data { ty, fields } => {
                let Some(wanted @ Ty::Named(id)) = self.program.notes.get(&ty.span) else { return refuse(span, "this pattern") };
                self.has_type(value, wanted, next, held, span)?;
                self.field_patterns(*id, 0, fields, value, next, held)?;
            }
            PatternKind::Variant { name, fields, .. } => {
                let Ty::Named(id) = value.ty else { return refuse(span, "this pattern") };
                let TypeKindInfo::Enum(all) = &self.program.types[id].kind else { return refuse(span, "this pattern") };
                let Some(variant) = all.iter().position(|(n, _)| *n == name.text) else { return refuse(span, "this pattern") };
                let (found, wanted) = (self.kind_of(value), self.kind_name(id, variant));
                let fits = self.value(format!("icmp eq ptr {found}, {wanted}"));
                self.go_on_if(&fits, next, held);
                self.field_patterns(id, variant, fields, value, next, held)?;
            }
            PatternKind::Tuple(_) | PatternKind::List { .. } => return refuse(span, "this pattern"),
        }
        for (op, literal) in tests {
            let literal = self.expr(literal)?;
            let fits = self.compare(op, value, &literal, span)?;
            self.drop_value(&literal);
            self.go_on_if(&fits.code, next, held);
        }
        Ok(())
    }

    fn field_patterns(&mut self, id: usize, variant: usize, patterns: &'a [Pattern], value: &Val, next: &str, held: usize) -> Made<()> {
        for (i, pattern) in patterns.iter().enumerate() {
            if pattern.kind != PatternKind::Any {
                let field = self.field(&value.code, id, variant, i, pattern.span)?;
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
        self.known(wanted, span)?;
        let kind = self.kind_of(value);
        let place = self.value(format!("getelementptr {{ ptr, ptr, ptr, i64, i64 }}, ptr {kind}, i64 0, i32 4"));
        let found = self.value(format!("load i64, ptr {place}"));
        let fits = self.value(format!("icmp eq i64 {found}, {id}"));
        self.go_on_if(&fits, next, held);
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
            let locals = std::mem::take(&mut self.body.locals);
            let owner = std::mem::replace(&mut self.body.this, owner);
            let value = self.expr(default);
            self.body.locals = locals;
            self.body.this = owner;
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
            Some(values) => self.object(id, variant, &values, span),
            None => Ok(Val::never()),
        }
    }

    /// `.Circle(2.0)`, whose type the checker noted at `at`.
    fn variant(&mut self, at: Span, name: &Name, args: &'a [Arg]) -> Made {
        if let Some(Ty::Named(id)) = self.program.notes.get(&at).map(Ty::present)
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
            _ => self.expr(expr),
        }
    }

    fn call(&mut self, function: &'a Expr, args: &'a [Arg], span: Span) -> Made {
        let name = match &function.kind {
            ExprKind::Variant(name) => return self.variant(function.span, name, args),
            ExprKind::Member { object, name, optional } => return self.member(object, name, *optional, Some(args), span),
            ExprKind::Name(name) if self.local(name).is_none() => name,
            _ => return refuse(span, "a call to a function in a variable"),
        };
        match self.program.globals.get(&function.span) {
            Some(Global::Function(id)) => return self.call_declared(*id, None, args, span),
            Some(Global::Type(id)) => return self.make(*id, 0, args, span),
            Some(_) => return refuse(span, "a call to a value"),
            None => {}
        }
        if self.body.this.is_some() && self.program.targets.contains_key(&function.span) {
            let this = self.this(span)?;
            return self.call_attached(this, name, function.span, args, span);
        }
        if name != "print" {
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

    /// Calls a function, which takes over the references of `this` and the arguments.
    fn call_declared(&mut self, id: usize, this: Option<Val>, args: &'a [Arg], span: Span) -> Made {
        let info = &self.program.functions[id];
        let Some(signature) = &info.signature else { return refuse(span, "this function") };
        if info.foreign.is_some() {
            return refuse(span, "a call to C");
        }
        if info.action.is_some() {
            return refuse(span, "an action");
        }
        if !signature.generics.is_empty() {
            return refuse(span, "a generic function");
        }
        let fails = !signature.fails.is_empty();
        let result = self.result_type(&signature.result, fails, span)?;
        if self.wanted.insert(format!("@f{id}")) {
            self.jobs.push(Job::Function(id));
        }
        let slots: Vec<Slot> = signature.params.iter().zip(&info.decl.params).map(|(p, written)| Slot { name: &p.name, ty: Some(p.ty.clone()), default: written.default.as_ref() }).collect();
        if let Some(this) = &this {
            self.hold(this);
        }
        let values = self.args(args, &slots, this.as_ref(), span)?;
        if let Some(this) = &this {
            self.let_go(this);
        }
        let Some(values) = values else { return Ok(Val::never()) };
        self.guard_stack(span);
        let mut list = Vec::new();
        for value in this.iter().chain(&values) {
            list.push(format!("{} {}", self.known(&value.ty, span)?, value.code));
        }
        let call = format!("call {result} @f{id}({})", list.join(", "));
        let nothing = matches!(signature.result, Ty::Void | Ty::Never);
        let mut code = String::new();
        if nothing && !fails {
            self.line(call);
        } else {
            code = self.value(call);
        }
        if fails {
            let error = if nothing { code.clone() } else { self.value(format!("extractvalue {result} {code}, 0")) };
            let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
            let bad = self.value(format!("icmp ne ptr {error}, null"));
            self.split(&bad, &failed, &fine);
            self.label_after_jump(&failed);
            self.raise(&error, span)?;
            self.label_after_jump(&fine);
            if !nothing {
                code = self.value(format!("extractvalue {result} {code}, 1"));
            }
        }
        if signature.result == Ty::Never {
            self.line("unreachable");
            self.body.ended = true;
            return Ok(Val::never());
        }
        Ok(Val::new(signature.result.clone(), code))
    }

    /// A call to a function that belongs to the type of `this`.
    fn call_attached(&mut self, this: Val, name: &str, at: Span, args: &'a [Arg], span: Span) -> Made {
        let Some(Target::Attached(ty)) = self.program.targets.get(&at) else { return refuse(at, "a function of a trait") };
        let program = self.program;
        let functions = program.attached.iter().filter(|a| a.ty == *ty).flat_map(|a| &a.functions);
        match functions.copied().find(|id| program.functions[*id].decl.name.text == name) {
            Some(id) => self.call_declared(id, Some(this), args, span),
            None => refuse(at, &format!("`{name}`")),
        }
    }

    /// A field or computed property of a value, which is dropped.
    fn part(&mut self, value: Val, name: &str, span: Span) -> Made {
        if let Ty::Named(id) = value.ty {
            match &self.program.types[id].kind {
                TypeKindInfo::Data(fields) => {
                    if let Some(i) = fields.iter().position(|f| f.name == name) {
                        let field = self.field(&value.code, id, 0, i, span)?;
                        self.keep(&field);
                        self.drop_value(&value);
                        return Ok(field);
                    }
                }
                TypeKindInfo::Distinct(inner) if name == "value" => return Ok(Val::new(inner.clone(), value.code)),
                _ => {}
            }
        }
        if let Some(Target::Attached(ty)) = self.program.targets.get(&span) {
            for (i, attached) in self.program.attached.iter().enumerate().filter(|(_, a)| a.ty == *ty) {
                let Some(place) = attached.computed.iter().position(|c| c.name.text == name) else { continue };
                if self.wanted.insert(format!("@m{i}.{place}")) {
                    self.jobs.push(Job::Computed(i, place));
                }
                self.guard_stack(span);
                let result = attached.computed[place].ty.clone();
                let call = format!("call {} @m{i}.{place}({} {})", self.known(&result, span)?, self.known(&value.ty, span)?, value.code);
                return Ok(Val::new(result, self.value(call)));
            }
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
            let TypeKindInfo::Enum(all) = &self.program.types[*id].kind else { return refuse(span, &format!("`{first}.{}`", name.text)) };
            let Some(variant) = all.iter().position(|(n, _)| *n == name.text) else { return refuse(span, "this variant") };
            return self.make(*id, variant, args.unwrap_or(&[]), span).map(Some);
        }
        let ty = match first.as_str() {
            "Int" => Ty::Int,
            "Float" => Ty::Float,
            _ => match crate::types::SIZED.iter().find(|(n, ..)| n == first) {
                Some((sized, ..)) => Ty::Sized(sized),
                // The checker has found it in `self`, which `values` tells. Otherwise it is a module or another type.
                None if self.program.values.contains_key(&object.span) => return Ok(None),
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
        let (Some(args), "read_text" | "write_text") = (args, name.text.as_str()) else { return refuse(span, &format!("`fs.{}`", name.text)) };
        let Some(error) = self.program.type_names.get("IoError").copied().flatten() else { return refuse(span, "`IoError`") };
        let slots = ["path", "text"].map(|name| Slot { name, ty: Some(Ty::Str), default: None });
        let reads = name.text == "read_text";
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
        Ok(if reads { Val::new(Ty::Str, self.value(format!("load ptr, ptr {out}"))) } else { Val::void() })
    }

    /// A property or function of a value, or of a type such as `Int`.
    fn member(&mut self, object: &'a Expr, name: &'a Name, optional: bool, args: Option<&'a [Arg]>, span: Span) -> Made {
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
            self.go_on_if(&present, &label, held);
            value = self.unwrap(&value, span)?;
        }
        if let (Some(args), true) = (args, self.program.targets.contains_key(&name.span)) {
            return self.call_attached(value, &name.text, name.span, args, span);
        }
        let group = match value.ty {
            Ty::Str => "Text",
            Ty::Int | Ty::Sized(_) => "Whole",
            _ => "",
        };
        let declared = library(group, &name.text).filter(|_| !self.program.targets.contains_key(&name.span));
        let Some(declared) = declared else {
            if args.is_some() {
                return refuse(span, "a call to a function in a field");
            }
            return self.part(value, &name.text, name.span);
        };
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
        let slots: Vec<Slot> = declared.params.iter().map(|p| Slot { name: &p.name.text, ty: None, default: None }).collect();
        self.hold(&value);
        let args = self.args(args.unwrap_or(&[]), &slots, None, span)?;
        self.let_go(&value);
        let Some(args) = args else { return Ok(Val::never()) };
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
