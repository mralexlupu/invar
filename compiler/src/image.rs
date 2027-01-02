//! A compiled program: its machine code, and what the runtime has to know about its types.
//!
//! Nothing here refers to the source, so `sorrel build` can write it to a file. Code is named by its place in `offsets`.
//! Everything has an order, so that the same program always gives the same file.

use crate::ast::Function;
use crate::check::TypeInfo;
use crate::diag::{Diag, Span};
use crate::types::Ty;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// A piece of machine code, by its place in `Image::offsets`.
pub(crate) type CodeId = u32;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Image {
    pub types: Vec<TypeInfo<'static>>,
    /// The built-in types, by name.
    pub type_names: BTreeMap<String, Option<usize>>,
    pub functions: Vec<FunctionImage>,
    pub constants: Vec<Constant>,
    /// Of entities and stores.
    pub shapes: BTreeMap<usize, Shape>,
    /// The default of each field of a header, by the type and the variant.
    pub defaults: BTreeMap<(usize, Option<usize>), Vec<Option<CodeId>>>,
    pub data_rules: BTreeMap<usize, Vec<Rule>>,
    /// Computed properties: the type, the name and the code.
    pub computed: Vec<(usize, String, CodeId)>,
    /// The `compare` of each type that writes its own.
    pub orders: BTreeMap<usize, usize>,
    /// The functions of traits that the program uses.
    pub traits: Vec<TraitFunction>,
    /// The places in `traits` of some that the runtime itself calls.
    pub laws: Laws,
    pub upgrades: BTreeMap<usize, Upgrades>,
    pub views: Vec<View>,
    /// Where entities are made that belong in a table.
    pub for_tables: BTreeSet<Span>,
    pub has_window: bool,
    /// What C can call, if this is a library.
    pub exports: Vec<crate::export::Export>,
    /// The statements of the first file.
    pub entry: CodeId,
    pub tests: Vec<Test>,
    /// Creations of `data` from constants, which are checked before the program runs.
    pub certain: Vec<(Span, CodeId)>,

    /// Each `assert` outside functions that uses only constants. They are checked before the program runs too.
    pub asserts: Vec<(Span, CodeId)>,

    // What the code refers to by number.
    pub texts: Vec<Arc<str>>,
    /// Embedded files, and whether each is used as text.
    pub embedded: Vec<(Arc<[u8]>, bool)>,
    /// The numbers of this type in the source.
    pub decimals: Vec<crate::decimal::Decimal>,
    pub names: Vec<String>,
    /// Text with holes, which are `None`.
    pub templates: Vec<Vec<Option<String>>>,
    pub library: Vec<LibraryFunction>,
    pub tys: Vec<Ty>,
    /// The fields that each `with` changes.
    pub changes: Vec<Vec<Vec<String>>>,
    /// The type parameters that a call gives number types.
    pub kinds: Vec<Vec<(u32, Ty)>>,
    pub patterns: Vec<Pattern>,

    pub files: Vec<Places>,
    pub offsets: Vec<u32>,
    /// How many parameters each piece of code has.
    pub params: Vec<u32>,
    pub code: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Constant {
    pub name: String,
    /// What works out its value.
    pub code: CodeId,
    pub span: Span,
    /// The compiler computes it, because nothing in it can change.
    pub is_fixed: bool,
    pub value: Option<crate::value::Frozen>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FunctionImage {
    pub name: String,
    /// How many results it remembers.
    pub memo: Option<usize>,
    /// For an action: the code of its `when`.
    pub action: Option<Option<CodeId>>,
    pub foreign: Option<ForeignImage>,
    pub code: Option<CodeId>,
}

/// A C function.
#[derive(Serialize, Deserialize)]
pub(crate) struct ForeignImage {
    pub library: Option<String>,
    /// Without a body, which C functions do not have.
    pub decl: Function,
    pub params: Vec<Ty>,
    pub result: Ty,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Shape {
    pub parts: BTreeMap<String, Part>,
    /// What each field in the body starts with.
    pub body: Vec<Start>,
    pub rules: Vec<Rule>,
}

/// How an entity's member is read.
#[derive(Serialize, Deserialize)]
pub(crate) enum Part {
    Field(usize),
    Table(usize),
    /// Every entity of this type whose given field is this one.
    Many(Ty, usize),
    Expose(Vec<String>),
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Start {
    Code(CodeId),
    Default(Ty),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Rule {
    pub text: String,
    pub code: CodeId,
    /// The whole numbers in it, which say where tests should look.
    pub numbers: Vec<i128>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TraitFunction {
    pub name: String,
    /// The types that have it, and their function.
    pub all: Vec<(Ty, usize)>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Laws {
    pub next: Option<u32>,
    pub combine: Option<u32>,
    pub add: Option<u32>,
    pub subtract: Option<u32>,
    pub multiply: Option<u32>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct View {
    pub owner: Option<usize>,
    /// What `ui.run` shows, which has no name.
    pub is_main: bool,
    pub code: CodeId,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Test {
    pub name: String,
    /// The name, type and place of each input.
    pub inputs: Vec<(String, Ty, Span)>,
    pub code: CodeId,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LibraryFunction {
    pub group: String,
    pub name: String,
    /// The result, where the call was checked.
    pub ty: Option<Ty>,
}

/// Which names a pattern of `for var` gives, to put the value back together.
#[derive(Serialize, Deserialize)]
pub(crate) enum Pattern {
    Name,
    /// The parts of a tuple, `data` or variant.
    Parts(Vec<Pattern>),
    /// Nothing in it can change.
    Fixed,
}

/// The versions of a store that is kept in a file.
#[derive(Serialize, Deserialize)]
pub(crate) struct Upgrades {
    pub version: u32,
    /// What a file saved by each older version says about its types.
    pub shapes: Vec<Vec<String>>,
    /// The first turns version 1 into version 2.
    pub steps: Vec<Step>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Step {
    pub entities: Vec<EntityStep>,
    /// By the old type.
    pub values: BTreeMap<usize, ValueStep>,
}

/// How each row of an old table becomes one of a new table.
#[derive(Serialize, Deserialize)]
pub(crate) struct EntityStep {
    pub ty: usize,
    /// `None` if the table is dropped.
    pub to: Option<(String, Vec<(String, Source)>)>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Source {
    /// The value of this old field.
    Old(usize),
    Code(StepCode),
    /// The default that this field has now: type, variant and field.
    Default(usize, Option<usize>, usize),
    Nothing,
}

/// The right side of `Invoice.due = ...`
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct StepCode {
    pub code: CodeId,
    /// It gives a function of the old value.
    pub takes_old: bool,
    pub span: Span,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ValueStep {
    pub to: usize,
    pub whole: Option<StepCode>,
    pub fields: Vec<Source>,
    /// For each old variant: what replaces it, or its new place and fields.
    pub variants: Vec<VariantStep>,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum VariantStep {
    Replace(StepCode),
    Keep(usize, Vec<Source>),
}

/// Where the lines of a source file start, so that a message can name its place without the text.
#[derive(Serialize, Deserialize)]
pub(crate) struct Places {
    pub name: String,
    pub base: usize,
    /// The position after each line break.
    pub lines: Vec<u32>,
    /// The bytes that do not start a character.
    pub inner: Vec<u32>,
}

impl Places {
    pub fn new(name: String, base: usize, text: &str) -> Self {
        let bytes = || text.bytes().zip(0u32..);
        let lines = bytes().filter(|(b, _)| *b == b'\n').map(|(_, i)| i + 1).collect();
        let inner = bytes().filter(|(b, _)| (0x80..0xc0).contains(b)).map(|(_, i)| i).collect();
        Places { name, base, lines, inner }
    }

    /// The line and column of a position in this file, counted from 1.
    fn find(&self, at: usize) -> (usize, usize) {
        let at = at as u32;
        let line = self.lines.partition_point(|start| *start <= at);
        let start = if line == 0 { 0 } else { self.lines[line - 1] };
        let inner = self.inner.partition_point(|i| *i < at) - self.inner.partition_point(|i| *i < start);
        (line + 1, (at - start) as usize - inner + 1)
    }
}

impl Image {
    /// A message as a built program shows it, which does not have its source.
    pub fn render(&self, diag: &Diag) -> String {
        let Some(file) = self.files.iter().rev().find(|f| f.base <= diag.span.start) else { return format!("error: {}", diag.message) };
        let (line, column) = file.find(diag.span.start - file.base);
        let mut out = format!("error: {}\n --> {}:{line}:{column}\n", diag.message, file.name);
        if let Some(help) = &diag.help {
            out.push_str(&format!("  = help: {help}\n"));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_are_those_of_the_source() {
        let text = "a\nșb = 1\n\n  漢字 x\r\nlast";
        let places = Places::new("f".into(), 0, text);
        for (at, _) in text.char_indices().chain([(text.len(), ' ')]) {
            let diag = Diag::new(Span::new(at, at), "");
            assert_eq!(places.find(at), diag.position(text), "{at}");
        }
    }
}
