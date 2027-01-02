//! Turns a checked program into machine code.
//!
//! Every function, closure, default, rule, view and test becomes a piece of code of its own, which Cranelift makes from
//! what `body.rs` and `expr.rs` tell it. The pieces call each other directly, and `run::support` for what they do not do
//! themselves. They know only addresses relative to their own, so the result can be put anywhere in memory, and into a
//! file. Together with what the runtime has to know about types it is an `Image`.

mod body;
mod exports;
mod expr;
mod loops;
mod patterns;
mod views;

pub(crate) use exports::compile as compile_exports;

use crate::ast::*;
use crate::check::{Program, Target, TypeKindInfo, library};
use crate::diag::{Diag, Span};
use crate::image::{self, CodeId, FunctionImage, Image, LibraryFunction, Part, Places, Rule, Shape, Start, StepCode};
use crate::sources::Sources;
use crate::types::Ty;
use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::ExternalName;
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{MachReloc, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;
use std::collections::{BTreeMap, HashMap, VecDeque};

/// Where pieces of code start.
const ALIGN: usize = 16;

/// Compiles a program without mistakes. Fails on a system that there is no code generator for, and if a function is
/// larger than the code generator allows.
pub(crate) fn compile(sources: &Sources, program: &Program) -> Result<Image, Diag> {
    let mut unit = Unit::new(sources, program).map_err(|problem| Diag::new(Span::default(), problem))?;
    unit.describe();
    unit.run()?;
    unit.link()
}

/// What a piece of code is made from.
#[derive(Clone)]
enum Source_<'a> {
    Expr(&'a Expr),
    /// Its value does not matter.
    Block(&'a Block),
    Stmts(Vec<&'a Stmt>),
    View(&'a Block),
}

/// Something that still has to be compiled.
struct Job<'a> {
    code: CodeId,
    source: Source_<'a>,
    /// The names of the parameters, and the types of those that have one.
    params: Vec<(&'a str, Option<Ty>)>,
    this: Option<Ty>,
    /// The function that this is, to recognize calls of itself.
    function: Option<usize>,
    /// For a function, whose errors are for its caller. Elsewhere, the place of an error is kept.
    is_body: bool,
    /// For a closure: what it uses from around it, and whether it also uses `self`, which comes last.
    held: Vec<Held<'a>>,
    holds_this: bool,
    is_closure: bool,
    /// It leaves its parameters as they are, because other code uses them next.
    borrows: bool,
}

/// A variable that a closure uses from around it.
#[derive(Clone)]
struct Held<'a> {
    name: &'a str,
    /// It can change, so it is shared and not copied.
    is_cell: bool,
    is_scope: bool,
}

/// A computed property or a function of a type.
#[derive(Clone, Copy)]
enum Attachment {
    Computed(CodeId),
    Function(usize),
}

struct Piece {
    bytes: Vec<u8>,
    calls: Vec<Call>,
}

/// A place in a piece that says how far another piece is.
struct Call {
    at: u32,
    kind: Reloc,
    extra: i64,
    target: CodeId,
}

struct Unit<'a> {
    sources: &'a Sources,
    program: &'a Program<'a>,
    isa: OwnedTargetIsa,
    image: Image,
    jobs: VecDeque<Job<'a>>,
    pieces: Vec<Option<Piece>>,
    /// The code of each expression that stands on its own, such as a default. Its type and place come from the source.
    exprs: HashMap<*const Expr, CodeId>,
    headers: HashMap<usize, &'a [Param]>,
    variants: HashMap<usize, &'a [Variant]>,
    attached: HashMap<&'a Ty, HashMap<&'a str, Attachment>>,
    traits: HashMap<*const Function, u32>,
    texts: HashMap<String, usize>,
    names: HashMap<String, usize>,
    library: HashMap<(String, String, Option<Ty>), usize>,
    tys: HashMap<Ty, usize>,
}

/// What the code is made for: the kind of processor that this runs on, but nothing that only newer ones can do, because
/// a built program goes to other computers.
fn target() -> Result<OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        ("unwind_info", "false"),
        // Large frames touch every page, so that running out of stack is noticed.
        ("enable_probestack", "true"),
        ("probestack_strategy", "inline"),
    ] {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    let host = target_lexicon::Triple::host();
    let builder = cranelift_codegen::isa::lookup(host.clone()).map_err(|_| format!("Sorrel cannot make programs for {host} yet"))?;
    builder.finish(settings::Flags::new(flags)).map_err(|e| e.to_string())
}

impl<'a> Unit<'a> {
    fn new(sources: &'a Sources, program: &'a Program<'a>) -> Result<Self, String> {
        Ok(Unit {
            sources,
            program,
            isa: target()?,
            image: Image::default(),
            jobs: VecDeque::new(),
            pieces: Vec::new(),
            exprs: HashMap::new(),
            headers: HashMap::new(),
            variants: HashMap::new(),
            attached: HashMap::new(),
            traits: HashMap::new(),
            texts: HashMap::new(),
            names: HashMap::new(),
            library: HashMap::new(),
            tys: HashMap::new(),
        })
    }

    // ------------------------------------------------------------ Numbers for what code refers to

    /// A number for a piece of code that will be made later.
    fn reserve(&mut self, params: usize) -> CodeId {
        self.pieces.push(None);
        self.image.params.push(params as u32);
        self.pieces.len() as CodeId - 1
    }

    /// The code that works out an expression that stands on its own, except for `this`.
    fn expr_code(&mut self, expr: &'a Expr, this: Option<&Ty>) -> CodeId {
        if let Some(code) = self.exprs.get(&std::ptr::from_ref(expr)) {
            return *code;
        }
        let code = self.reserve(0);
        self.exprs.insert(expr, code);
        self.jobs.push_back(Job { code, source: Source_::Expr(expr), params: Vec::new(), this: this.cloned(), function: None, is_body: false, held: Vec::new(), holds_this: false, is_closure: false, borrows: false });
        code
    }

    fn text(&mut self, text: &str) -> usize {
        if let Some(known) = self.texts.get(text) {
            return *known;
        }
        self.image.texts.push(text.into());
        self.texts.insert(text.into(), self.image.texts.len() - 1);
        self.image.texts.len() - 1
    }

    fn name(&mut self, name: &str) -> usize {
        if let Some(known) = self.names.get(name) {
            return *known;
        }
        self.image.names.push(name.into());
        self.names.insert(name.into(), self.image.names.len() - 1);
        self.image.names.len() - 1
    }

    fn ty(&mut self, ty: &Ty) -> usize {
        if let Some(known) = self.tys.get(ty) {
            return *known;
        }
        self.image.tys.push(ty.clone());
        self.tys.insert(ty.clone(), self.image.tys.len() - 1);
        self.image.tys.len() - 1
    }

    fn library_function(&mut self, group: &str, name: &str, ty: Option<&Ty>) -> usize {
        let key = (group.to_string(), name.to_string(), ty.cloned());
        if let Some(known) = self.library.get(&key) {
            return *known;
        }
        self.image.library.push(LibraryFunction { group: key.0.clone(), name: key.1.clone(), ty: key.2.clone() });
        self.library.insert(key, self.image.library.len() - 1);
        self.image.library.len() - 1
    }

    // ------------------------------------------------------------ Describing the program

    /// Notes what the runtime has to know, and what code there will be.
    fn describe(&mut self) {
        let (sources, program) = (self.sources, self.program);
        self.image.types = program.types.iter().map(|t| t.detached()).collect();
        self.image.type_names = program.type_names.iter().map(|(name, id)| (name.clone(), *id)).collect();
        self.image.for_tables = program.for_tables.iter().copied().collect();
        self.image.has_window = program.has_window;
        self.image.files = sources.modules.iter().enumerate().map(|(i, m)| Places::new(m.shown_name(i == 0), m.base, &m.text)).collect();

        let items = || sources.modules.iter().flat_map(|m| &m.file.items);
        for item in items() {
            self.declare(item);
        }
        for id in 0..program.functions.len() {
            self.declare_function(id);
        }
        for (id, value) in program.constants.iter().enumerate() {
            let (name, is_fixed) = program.constant_names.get(id).cloned().unwrap_or_default();
            let code = self.expr_code(value, None);
            self.image.constants.push(image::Constant { name, code, span: value.span, is_fixed, value: None });
        }
        for attached in &program.attached {
            let mut members = self.attached.remove(&attached.ty).unwrap_or_default();
            for computed in &attached.computed {
                let code = self.expr_code(computed.value, Some(&attached.ty));
                members.entry(&computed.name.text).or_insert(Attachment::Computed(code));
                if let Some(id) = attached.ty.id() {
                    self.image.computed.push((id, computed.name.text.clone(), code));
                }
            }
            for &id in &attached.functions {
                members.entry(&program.functions[id].decl.name.text).or_insert(Attachment::Function(id));
            }
            self.attached.insert(&attached.ty, members);
            if let (Some(_), Some(id)) = (attached.ord, attached.ty.id())
                && let Some(&compare) = attached.functions.iter().find(|f| program.functions[**f].decl.name.text == "compare")
            {
                self.image.orders.insert(id, compare);
            }
            for id in attached.traits.iter().filter_map(|(ty, _)| ty.id()) {
                let TypeKindInfo::Trait(wanted) = program.types[id].kind else { continue };
                for function in wanted {
                    let same_type = program.attached.iter().filter(|a| a.ty == attached.ty).flat_map(|a| &a.functions);
                    let found = attached.functions.iter().chain(same_type).find(|f| program.functions[**f].decl.name.text == function.name.text);
                    if let Some(&found) = found.or_else(|| program.defaults.get(&function.name.span)) {
                        let place = self.trait_function(function) as usize;
                        self.image.traits[place].all.push((attached.ty.clone(), found));
                    }
                }
            }
        }
        let mut law = |group, name| library(group, name).map(|function| self.trait_function(function));
        self.image.laws = image::Laws {
            next: law("Next", "next"),
            combine: law("Combine", "combine"),
            add: law("Add", "add"),
            subtract: law("Subtract", "subtract"),
            multiply: law("Multiply", "multiply"),
        };
        for (id, info) in program.types.iter().enumerate() {
            if let TypeKindInfo::Entity(details) = &info.kind
                && !self.image.shapes.contains_key(&id)
            {
                // An entity of an older version, in an upgrade step.
                let parts = details.fields.iter().enumerate().map(|(i, f)| (f.name.clone(), Part::Field(i))).collect();
                self.image.shapes.insert(id, Shape { parts, ..Shape::default() });
            }
        }
        for (id, rules) in in_order(&program.data_rules) {
            let this = self.own_type(*id);
            let rules = rules.iter().map(|(text, condition)| self.rule(text, condition, &this)).collect();
            self.image.data_rules.insert(*id, rules);
        }
        for view in &program.views {
            let code = self.reserve(view.decl.params.len());
            let this = view.owner.map(|id| self.own_type(id));
            self.image.views.push(image::View { owner: view.owner, is_main: view.name().is_empty(), code });
            self.jobs.push_back(Job { code, source: Source_::View(&view.decl.body), params: self.params(&view.decl.params), this, function: None, is_body: false, held: Vec::new(), holds_this: false, is_closure: false, borrows: false });
        }
        self.declare_upgrades();

        let statements = sources.modules[0].file.items.iter().filter_map(|i| if let ItemKind::Stmt(stmt) = &i.kind { Some(stmt) } else { None });
        // The compiler checks these itself.
        let statements = statements.filter(|s| !program.asserts.iter().any(|a| a.span == s.span));
        let code = self.reserve(0);
        self.image.entry = code;
        self.jobs.push_back(Job { code, source: Source_::Stmts(statements.collect()), params: Vec::new(), this: None, function: None, is_body: false, held: Vec::new(), holds_this: false, is_closure: false, borrows: false });
        for item in items() {
            let ItemKind::Test { name, inputs, body } = &item.kind else { continue };
            let code = self.reserve(inputs.len());
            let params = self.params(inputs);
            let named = params.iter().zip(inputs).map(|((name, ty), p)| (name.to_string(), ty.clone().unwrap_or(Ty::Unknown), p.ty.span)).collect();
            self.image.tests.push(image::Test { name: name.clone(), inputs: named, code });
            self.jobs.push_back(Job { code, source: Source_::Block(body), params, this: None, function: None, is_body: false, held: Vec::new(), holds_this: false, is_closure: false, borrows: false });
        }
        for stmt in &program.asserts {
            let code = self.reserve(0);
            self.image.asserts.push((stmt.span, code));
            self.jobs.push_back(Job { code, source: Source_::Stmts(vec![stmt]), params: Vec::new(), this: None, function: None, is_body: false, held: Vec::new(), holds_this: false, is_closure: false, borrows: false });
        }
        for expr in &program.certain {
            let code = self.expr_code(expr, None);
            self.image.certain.push((expr.span, code));
        }
    }

    /// A declared type as its own members see it.
    fn own_type(&self, id: usize) -> Ty {
        let generics = &self.program.types[id].generics;
        if generics.is_empty() { Ty::Named(id) } else { Ty::Generic(id, generics.iter().map(|(name, _)| Ty::Param(name.clone())).collect()) }
    }

    fn params(&self, params: &'a [Param]) -> Vec<(&'a str, Option<Ty>)> {
        params.iter().map(|p| (p.name.text.as_str(), self.program.notes.get(&p.ty.span).cloned())).collect()
    }

    fn trait_function(&mut self, function: &Function) -> u32 {
        let all = &mut self.image.traits;
        *self.traits.entry(function).or_insert_with(|| {
            all.push(image::TraitFunction { name: function.name.text.clone(), all: Vec::new() });
            all.len() as u32 - 1
        })
    }

    fn rule(&mut self, text: &str, condition: &'a Expr, this: &Ty) -> Rule {
        let mut numbers = Vec::new();
        numbers_in(condition, &mut numbers);
        Rule { text: text.into(), code: self.expr_code(condition, Some(this)), numbers }
    }

    fn declare_function(&mut self, id: usize) {
        let info = &self.program.functions[id];
        let decl = info.decl;
        let mut function = FunctionImage { name: decl.name.text.clone(), memo: decl.memo, action: None, foreign: None, code: None };
        if let (Some(from), Some(signature)) = (info.foreign, &info.signature) {
            function.foreign = Some(image::ForeignImage {
                library: from.library.map(String::from),
                decl: Function { body: None, ..decl.clone() },
                params: signature.params.iter().map(|p| p.ty.clone()).collect(),
                result: signature.result.clone(),
            });
        } else if let Some(body) = &decl.body {
            let source = match body {
                Body::Expr(value) => Source_::Expr(value),
                Body::Block(block) => Source_::Block(block),
            };
            let mut add = |source, is_when: bool| {
                let code = self.reserve(decl.params.len());
                let job = Job { code, source, params: self.params(&decl.params), this: info.owner.clone(), function: (!is_when).then_some(id), is_body: !is_when, held: Vec::new(), holds_this: false, is_closure: false, borrows: is_when };
                self.jobs.push_back(job);
                code
            };
            function.code = Some(add(source, false));
            function.action = info.action.map(|(when, _)| when.map(|when| add(Source_::Expr(when), true)));
        }
        self.image.functions.push(function);
    }

    /// The type that the name at this place declares.
    fn type_at(&self, span: Span) -> Option<usize> {
        if let Some(crate::check::Global::Type(id)) = self.program.globals.get(&span) { Some(*id) } else { None }
    }

    /// The code of the defaults in a header.
    fn defaults(&mut self, header: &'a [Param]) -> Vec<Option<CodeId>> {
        header.iter().map(|p| p.default.as_ref().map(|value| self.expr_code(value, None))).collect()
    }

    fn declare(&mut self, item: &'a Item) {
        let (name, header, members): (&Name, &'a [Param], &'a [Member]) = match &item.kind {
            ItemKind::Enum { name, variants, .. } => {
                if let Some(id) = self.type_at(name.span) {
                    self.variants.insert(id, variants);
                    for (i, variant) in variants.iter().enumerate() {
                        let defaults = self.defaults(&variant.fields);
                        self.image.defaults.insert((id, Some(i)), defaults);
                    }
                }
                return;
            }
            ItemKind::Data(decl) => {
                if let Some(id) = self.type_at(decl.name.span) {
                    self.headers.insert(id, &decl.header);
                    let defaults = self.defaults(&decl.header);
                    self.image.defaults.insert((id, None), defaults);
                }
                return;
            }
            ItemKind::Entity(decl) => (&decl.name, &decl.header, &decl.members),
            ItemKind::Store { name, members, .. } => (name, &[], members),
            _ => return,
        };
        let Some(id) = self.type_at(name.span) else { return };
        self.headers.insert(id, header);
        let defaults = self.defaults(header);
        self.image.defaults.insert((id, None), defaults);
        let this = self.own_type(id);
        let mut shape = Shape::default();
        for (i, param) in header.iter().enumerate() {
            shape.parts.insert(param.name.text.clone(), Part::Field(i));
        }
        let mut tables = 0;
        for member in members {
            match &member.kind {
                MemberKind::Field { ty, name, value, .. } => {
                    shape.parts.insert(name.text.clone(), Part::Field(header.len() + shape.body.len()));
                    shape.body.push(match value {
                        Some(value) => Start::Code(self.expr_code(value, None)),
                        None => Start::Default(self.program.notes.get(&ty.span).cloned().unwrap_or(Ty::Unknown)),
                    });
                }
                MemberKind::Rule { text, condition } => shape.rules.push(self.rule(text, condition, &this)),
                MemberKind::Table { name, .. } => {
                    shape.parts.insert(name.text.clone(), Part::Table(tables));
                    tables += 1;
                }
                MemberKind::Many { ty, name, by } => {
                    if let Some(target) = self.program.notes.get(&ty.span)
                        && let Some(target_id) = target.id()
                        && let TypeKindInfo::Entity(info) = &self.program.types[target_id].kind
                        && let Some(field) = info.fields.iter().position(|f| f.name == by.text)
                    {
                        shape.parts.insert(name.text.clone(), Part::Many(target.clone(), field));
                    }
                }
                MemberKind::Expose(paths) => {
                    for path in paths {
                        shape.parts.insert(path[path.len() - 1].text.clone(), Part::Expose(path.iter().map(|n| n.text.clone()).collect()));
                    }
                }
                _ => {}
            }
        }
        self.image.shapes.insert(id, shape);
    }

    fn declare_upgrades(&mut self) {
        use crate::check::{self, VariantStep};
        fn step_code<'a>(unit: &mut Unit<'a>, step: &check::StepExpr<'a>) -> StepCode {
            StepCode { code: unit.expr_code(step.value, None), takes_old: step.takes_old, span: step.value.span }
        }
        fn source<'a>(unit: &mut Unit<'a>, source: &check::Source<'a>) -> image::Source {
            match source {
                check::Source::Old(i) => image::Source::Old(*i),
                check::Source::Expr(step) => image::Source::Code(step_code(unit, step)),
                check::Source::Default(ty, variant, field) => image::Source::Default(*ty, *variant, *field),
                check::Source::Nothing => image::Source::Nothing,
            }
        }
        let program = self.program;
        for (id, upgrades) in in_order(&program.upgrades) {
            let mut steps = Vec::new();
            for step in &upgrades.steps {
                let mut entities = Vec::new();
                for entity in &step.entities {
                    let to = entity.to.as_ref().map(|(name, fields)| (name.clone(), fields.iter().map(|(n, s)| (n.clone(), source(self, s))).collect()));
                    entities.push(image::EntityStep { ty: entity.ty, to });
                }
                let mut values = BTreeMap::new();
                for (ty, value) in in_order(&step.values) {
                    let whole = value.whole.as_ref().map(|s| step_code(self, s));
                    let fields = value.fields.iter().map(|s| source(self, s)).collect();
                    let mut variants = Vec::new();
                    for variant in &value.variants {
                        variants.push(match variant {
                            VariantStep::Replace(step) => image::VariantStep::Replace(step_code(self, step)),
                            VariantStep::Keep(to, fields) => image::VariantStep::Keep(*to, fields.iter().map(|s| source(self, s)).collect()),
                        });
                    }
                    values.insert(*ty, image::ValueStep { to: value.to, whole, fields, variants });
                }
                steps.push(image::Step { entities, values });
            }
            self.image.upgrades.insert(*id, image::Upgrades { version: upgrades.version, shapes: upgrades.shapes.clone(), steps });
        }
    }

    // ------------------------------------------------------------ Making the code

    fn run(&mut self) -> Result<(), Diag> {
        let mut context = FunctionBuilderContext::new();
        while let Some(job) = self.jobs.pop_front() {
            let code = job.code;
            let at = match &job.source {
                Source_::Expr(e) => e.span,
                Source_::Block(b) | Source_::View(b) => b.span,
                Source_::Stmts(all) => all.first().map_or(Span::default(), |s| s.span),
            };
            let made = body::compile(self, job, &mut context);
            self.finish(code, made, at)?;
        }
        Ok(())
    }

    /// Turns what was made for a piece of code into bytes.
    fn finish(&mut self, code: CodeId, function: cranelift_codegen::ir::Function, at: Span) -> Result<(), Diag> {
        let mut context = cranelift_codegen::Context::for_function(function);
        let compiled = context.compile(&*self.isa, &mut ControlPlane::default());
        let compiled = compiled.map_err(|e| Diag::new(at, format!("the code generator cannot handle this code: {:?}", e.inner)))?;
        let (bytes, relocs) = (compiled.code_buffer().to_vec(), compiled.buffer.relocs().to_vec());
        let named = context.func.params.user_named_funcs();
        let call = |reloc: MachReloc| match reloc.target {
            RelocTarget::ExternalName(ExternalName::User(target)) => Call { at: reloc.offset, kind: reloc.kind, extra: reloc.addend, target: named[target].index },
            _ => unreachable!("code refers only to other code"),
        };
        self.pieces[code as usize] = Some(Piece { bytes, calls: relocs.into_iter().map(call).collect() });
        Ok(())
    }

    /// Puts all pieces behind each other, and the distances between them into the calls.
    fn link(mut self) -> Result<Image, Diag> {
        let pieces: Vec<Piece> = self.pieces.into_iter().map(|p| p.expect("every piece is made")).collect();
        let mut code = Vec::new();
        for piece in &pieces {
            code.resize(code.len().next_multiple_of(ALIGN), 0);
            self.image.offsets.push(code.len() as u32);
            code.extend(&piece.bytes);
        }
        for (piece, start) in pieces.iter().zip(&self.image.offsets) {
            for call in &piece.calls {
                let target = self.image.offsets[call.target as usize];
                let at = (*start + call.at) as usize;
                let distance = i64::from(target) + call.extra - at as i64;
                set_distance(&mut code, at, call.kind, distance).map_err(|problem| Diag::new(Span::default(), problem))?;
            }
        }
        self.image.code = code;
        Ok(self.image)
    }
}

/// Writes how far something is into the instruction that refers to it.
fn set_distance(code: &mut [u8], at: usize, kind: Reloc, distance: i64) -> Result<(), String> {
    const TOO_LARGE: &str = "this program is too large for the code generator";
    match kind {
        Reloc::X86CallPCRel4 | Reloc::X86PCRel4 | Reloc::X86CallPLTRel4 => {
            let distance = i32::try_from(distance).map_err(|_| TOO_LARGE)?;
            code[at..at + 4].copy_from_slice(&distance.to_le_bytes());
        }
        Reloc::Arm64Call => {
            if distance.unsigned_abs() >= 1 << 27 {
                return Err(TOO_LARGE.into());
            }
            let old = u32::from_le_bytes(code[at..at + 4].try_into().expect("four bytes"));
            let new = old & !0x03ff_ffff | (distance >> 2) as u32 & 0x03ff_ffff;
            code[at..at + 4].copy_from_slice(&new.to_le_bytes());
        }
        kind => return Err(format!("the code generator asks for something unknown: {kind}")),
    }
    Ok(())
}

/// The entries of a map, always in the same order.
fn in_order<K: Ord, V>(map: &HashMap<K, V>) -> BTreeMap<&K, &V> {
    map.iter().collect()
}

/// The whole numbers in a condition.
fn numbers_in(expr: &Expr, out: &mut Vec<i128>) {
    match &expr.kind {
        ExprKind::Int(text) => {
            // Also for `-5`, which is a `-` and a 5.
            if let Ok(n) = text.parse::<i64>() {
                out.extend([i128::from(n), -i128::from(n)]);
            }
        }
        ExprKind::Binary { left, right, .. } => [left, right].into_iter().for_each(|e| numbers_in(e, out)),
        ExprKind::Unary { value, .. } => numbers_in(value, out),
        ExprKind::Call { function, args, .. } => {
            numbers_in(function, out);
            args.iter().for_each(|a| numbers_in(&a.value, out));
        }
        ExprKind::Member { object, .. } => numbers_in(object, out),
        ExprKind::Range { start, end, .. } => [start, end].into_iter().flatten().for_each(|e| numbers_in(e, out)),
        _ => {}
    }
}
