//! Turns tokens into a syntax tree, reporting as many mistakes as it can in one run.

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{StrTok, Tok, Token, lex, shift};

type Parsed<T> = Result<T, Diag>;

/// Words that can never be names. Others, such as `table` or `rule`, are keywords only where they make sense.
const RESERVED: &[&str] = &[
    "and", "assert", "break", "catch", "const", "continue", "defer", "else", "fail", "false", "for", "func", "if",
    "import", "in", "match", "none", "not", "or", "pub", "return", "self", "true", "try", "unsafe", "var", "void",
    "while", "with",
];

const STANDARD_MODULES: &[&str] = &["fs", "json", "ui", "env", "hash"];

const MAX_DEPTH: usize = 200;

pub fn parse(source: &str) -> (File, Vec<Diag>) {
    parse_at(source, 0)
}

/// Parses a file whose positions start at `base`.
pub fn parse_at(source: &str, base: usize) -> (File, Vec<Diag>) {
    let (file, diags, taken) = parse_once(source, base, Vec::new());
    if taken.is_empty() {
        return (file, diags);
    }
    // This is only known at the end, and it changes what `orders.length` means.
    let (file, diags, _) = parse_once(source, base, taken);
    (file, diags)
}

/// Also returns the names of imported modules, and `parallel`, that the file gives to something else. `taken` has them from an earlier try.
fn parse_once(source: &str, base: usize, taken: Vec<String>) -> (File, Vec<Diag>, Vec<String>) {
    let (mut tokens, mut diags) = lex(source);
    shift(&mut tokens, base);
    for diag in &mut diags {
        diag.span = Span::new(diag.span.start + base, diag.span.end + base);
    }
    let mut parser = Parser { extra: Vec::new(), tokens, pos: 0, diags, context: Context::default(), depth: 0, unclosed: false, imports: Vec::new(), declared: Vec::new(), taken };
    let file = parser.file();
    let mut diags = parser.diags;
    diags.sort_by_key(|d| d.span.start);
    diags.dedup_by_key(|d| d.span.start);
    let taken = parser.imports.into_iter().chain(["parallel".into()]).filter(|name| parser.declared.contains(name)).collect();
    (file, diags, taken)
}

/// `Invoice` or `T`, but not `LIMIT` or `total`.
fn is_type_name(word: &str) -> bool {
    word.starts_with(char::is_uppercase) && (word.chars().count() == 1 || word.contains(char::is_lowercase))
}

fn is_constant_name(word: &str) -> bool {
    word.starts_with(char::is_uppercase) && !is_type_name(word)
}

/// The Invar name for a type spelled as in C#, Java or similar.
fn known_type(word: &str) -> Option<&'static str> {
    Some(match word {
        "int" | "long" => "Int",
        "float" | "double" => "Float",
        "string" | "str" => "String",
        "bool" | "boolean" => "Bool",
        "char" => "Char",
        "decimal" => "Decimal",
        _ => return None,
    })
}

#[derive(Clone, Copy, Default)]
struct Context {
    /// Inside `( )` or `[ ]`, where line breaks mean nothing.
    in_brackets: bool,
    /// In a match guard, where `=>` ends the guard instead of making a closure.
    in_guard: bool,
    in_view: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum ParamsOf {
    Function,
    Data,
    Entity,
    /// The fields of `data` for C.
    Foreign,
}

#[derive(Clone, Copy, PartialEq)]
enum BodyRule {
    Required,
    /// In a trait, where a body is for the types that do not write their own.
    Optional,
    /// The name in C may follow, as in `= "MessageBoxW"`.
    Foreign,
}

struct Parser {
    /// Types that were declared inside the item that is being read.
    extra: Vec<Item>,
    tokens: Vec<Token>,
    pos: usize,
    diags: Vec<Diag>,
    context: Context,
    depth: usize,
    /// An unclosed `{` was reported; reporting the ones around it adds nothing.
    unclosed: bool,
    /// What the imported modules are called in this file.
    imports: Vec<String>,
    /// The names of variables, fields, functions and so on met so far.
    declared: Vec<String>,
    /// Imported modules whose names mean something else here. Their types can still be written as `orders.Order`.
    taken: Vec<String>,
}

impl Parser {
    // ------------------------------------------------------------ Tokens

    fn token(&self) -> &Token {
        &self.tokens[self.pos]
    }
    fn ahead(&self, n: usize) -> &Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }
    fn span(&self) -> Span {
        self.token().span
    }
    fn advance(&mut self) -> Span {
        let span = self.span();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        span
    }
    /// From `start` to the end of the last token read.
    fn since(&self, start: Span) -> Span {
        start.to(self.tokens[self.pos.saturating_sub(1)].span)
    }
    fn at_end(&self) -> bool {
        self.token().tok == Tok::Eof
    }
    fn is(&self, symbol: &str) -> bool {
        matches!(self.token().tok, Tok::Sym(s) if s == symbol)
    }
    fn ahead_is(&self, n: usize, symbol: &str) -> bool {
        matches!(self.ahead(n).tok, Tok::Sym(s) if s == symbol)
    }
    fn word(&self) -> Option<&str> {
        match &self.token().tok {
            Tok::Word(word) => Some(word),
            _ => None,
        }
    }
    fn is_word(&self, word: &str) -> bool {
        self.word() == Some(word)
    }
    /// The word `n` tokens ahead, if it is on the same line and could be a name.
    fn name_ahead(&self, n: usize) -> Option<&str> {
        match &self.ahead(n).tok {
            Tok::Word(w) if !self.ahead(n).new_line && !RESERVED.contains(&w.as_str()) => Some(w),
            _ => None,
        }
    }
    /// A keyword such as `table`, which is one only when a name follows it.
    fn is_soft(&self, word: &str) -> bool {
        self.is_word(word) && self.name_ahead(1).is_some()
    }
    fn is_soft_text(&self, word: &str) -> bool {
        self.is_word(word) && matches!(self.ahead(1).tok, Tok::Str(_))
    }
    fn eat(&mut self, symbol: &str) -> bool {
        let found = self.is(symbol);
        if found {
            self.advance();
        }
        found
    }
    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.is_word(word);
        if found {
            self.advance();
        }
        found
    }
    /// True if the current token continues the line before it.
    fn same_line(&self) -> bool {
        self.context.in_brackets || !self.token().new_line
    }
    fn is_op(&self, symbol: &str) -> bool {
        self.is(symbol) && self.same_line()
    }

    fn found(&self) -> String {
        match &self.token().tok {
            Tok::Word(word) => format!("`{word}`"),
            Tok::Int(n) | Tok::Float(n) => format!("`{n}`"),
            Tok::Str(_) => "a string".into(),
            Tok::Char(_) => "a character".into(),
            Tok::Sym(symbol) => format!("`{symbol}`"),
            Tok::Eof => "the end".into(),
        }
    }
    fn expected(&self, what: &str) -> Diag {
        Diag::new(self.span(), format!("expected {what}, found {}", self.found()))
    }
    fn expect(&mut self, symbol: &str) -> Parsed<Span> {
        if self.is(symbol) { Ok(self.advance()) } else { Err(self.expected(&format!("`{symbol}`"))) }
    }
    fn expect_word(&mut self, word: &str) -> Parsed<Span> {
        if self.is_word(word) { Ok(self.advance()) } else { Err(self.expected(&format!("`{word}`"))) }
    }

    // ------------------------------------------------------------ Helpers

    fn within<T>(&mut self, context: Context, parse: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.context, context);
        let result = parse(self);
        self.context = outer;
        result
    }
    fn in_brackets<T>(&mut self, parse: impl FnOnce(&mut Self) -> T) -> T {
        self.within(Context { in_brackets: true, in_guard: false, ..self.context }, parse)
    }
    fn deeper<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.depth >= MAX_DEPTH {
            return Err(Diag::new(self.span(), "this code is nested too deeply").help("split it into smaller parts"));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }
    /// Tries a reading of the code; if it does not fit, goes back as if nothing happened.
    fn attempt<T>(&mut self, parse: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let (pos, errors, declared) = (self.pos, self.diags.len(), self.declared.len());
        let result = parse(self);
        if result.is_none() {
            self.pos = pos;
            self.diags.truncate(errors);
            self.declared.truncate(declared);
        }
        result
    }
    /// Reads `item, item, ...` up to `close`. A comma before `close` is allowed.
    fn list<T>(&mut self, close: &str, mut item: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        self.in_brackets(|p| {
            let mut out = Vec::new();
            while !p.is(close) {
                out.push(item(p)?);
                if !p.eat(",") && !p.is(close) {
                    return Err(p.expected(&format!("`,` or `{close}`")));
                }
            }
            p.advance();
            Ok(out)
        })
    }

    /// Reads entries up to `}`, carrying on after mistakes.
    fn entries<T>(&mut self, open: Span, mut entry: impl FnMut(&mut Self) -> Parsed<T>) -> Vec<T> {
        let mut out = Vec::new();
        loop {
            if self.eat("}") {
                return out;
            }
            if self.at_end() {
                if !self.unclosed {
                    self.unclosed = true;
                    self.diags.push(Diag::new(open, "this `{` is never closed"));
                }
                return out;
            }
            let start = self.pos;
            match entry(self) {
                Ok(value) => out.push(value),
                Err(diag) => {
                    self.diags.push(diag);
                    self.recover(start);
                }
            }
        }
    }

    /// Skips to the next line or the `}` that ends the surrounding block.
    fn recover(&mut self, start: usize) {
        let mut depth = 0usize;
        loop {
            if self.at_end() {
                return;
            }
            if depth == 0 && (self.is("}") || (self.pos > start && self.token().new_line)) {
                return;
            }
            if self.is("{") {
                depth += 1;
            } else if self.is("}") {
                depth -= 1;
            }
            self.advance();
        }
    }

    fn end_of_line(&mut self) -> Parsed<()> {
        if self.is(";") {
            let span = self.advance();
            self.diags.push(Diag::new(span, "lines do not end with `;`").help("remove it"));
        }
        if self.token().new_line || self.is("}") || self.at_end() {
            return Ok(());
        }
        Err(self.expected("a new line"))
    }

    /// The name of a variable, field or function.
    fn name(&mut self, what: &str) -> Parsed<Name> {
        let Some(word) = self.word().map(String::from) else {
            return Err(self.expected(&format!("the name of {what}")));
        };
        if RESERVED.contains(&word.as_str()) {
            return Err(Diag::new(self.span(), format!("`{word}` is a keyword, so it cannot name {what}")));
        }
        if word.starts_with(char::is_uppercase) {
            return Err(Diag::new(self.span(), format!("the name of {what} starts with a lowercase letter")));
        }
        self.declared.push(word.clone());
        Ok(Name { text: word, span: self.advance() })
    }
    /// A name that was chosen elsewhere, such as that of an argument.
    fn label(&mut self, what: &str) -> Parsed<Name> {
        let name = self.name(what)?;
        self.declared.pop();
        Ok(name)
    }
    fn type_name(&mut self, what: &str) -> Parsed<Name> {
        match self.word().map(String::from) {
            Some(word) if is_type_name(&word) => Ok(Name { text: word, span: self.advance() }),
            Some(word) if !RESERVED.contains(&word.as_str()) => {
                Err(Diag::new(self.span(), format!("`{word}` is not a valid name for {what}"))
                    .help("start with a capital and use a lowercase letter, as in `Invoice`"))
            }
            _ => Err(self.expected(&format!("the name of {what}"))),
        }
    }
    fn plain_text(&mut self, what: &str) -> Parsed<String> {
        let text = match &self.token().tok {
            Tok::Str(parts) => match parts.as_slice() {
                [] => String::new(),
                [StrTok::Text(text)] => text.clone(),
                _ => return Err(Diag::new(self.span(), format!("{what} cannot contain `{{...}}`"))),
            },
            _ => return Err(self.expected(what)),
        };
        self.advance();
        Ok(text)
    }

    fn text(&mut self, what: &str) -> Parsed<Text> {
        let span = self.span();
        Ok(Name { text: self.plain_text(what)?, span })
    }

    // ------------------------------------------------------------ Items

    fn file(&mut self) -> File {
        let mut items = Vec::new();
        while !self.at_end() {
            if self.is("}") {
                let span = self.advance();
                self.diags.push(Diag::new(span, "this `}` closes nothing"));
                continue;
            }
            let start = self.pos;
            let words = if self.ahead_is(1, "{") { 1 } else { 2 };
            if self.is_word("pub") && self.ahead_is(words, "{") && (words == 1 || self.name_ahead(1) == Some("ext")) {
                items.append(&mut self.public_items());
                continue;
            }
            match self.item() {
                Ok(item) => {
                    let is_late = items.last().is_some_and(|i: &Item| !matches!(i.kind, ItemKind::Import(_)));
                    if is_late && matches!(item.kind, ItemKind::Import(_)) {
                        self.diags.push(Diag::new(item.span, "imports come first").help("move this to the top of the file"));
                    }
                    items.push(item);
                    items.append(&mut self.extra);
                }
                Err(diag) => {
                    self.diags.push(diag);
                    self.recover(start);
                }
            }
        }
        File { items }
    }

    /// Reads `pub { ... }` or `pub ext { ... }`, which is the same as writing that before each declaration in it.
    fn public_items(&mut self) -> Vec<Item> {
        let visibility = self.visibility();
        let word = visibility.word();
        let open = self.advance();
        let items = self.entries(open, |p| {
            let start = p.span();
            if p.is_word("import") {
                return Err(Diag::new(start, format!("an import cannot be `{word}`")).help("move this to the top of the file"));
            }
            if p.is_word("pub") {
                let own = p.visibility();
                let help = if own > visibility { "move this out of the block".into() } else { format!("remove this `{}`", own.word()) };
                let diag = Diag::new(start, format!("everything in this block is already `{word}`")).help(help);
                if p.is("{") {
                    return Err(diag);
                }
                p.diags.push(diag);
            }
            let kind = p.item_kind(visibility)?;
            p.end_of_line()?;
            let mut items = vec![Item { visibility, kind, span: p.since(start) }];
            items.append(&mut p.extra);
            Ok(items)
        });
        if let Err(diag) = self.end_of_line() {
            self.diags.push(diag);
            self.recover(self.pos);
        }
        items.into_iter().flatten().collect()
    }

    /// Reads `pub` or `pub ext`, if there is one.
    fn visibility(&mut self) -> Visibility {
        if !self.eat_word("pub") {
            Visibility::Private
        } else if self.eat_word("ext") {
            Visibility::External
        } else {
            Visibility::Internal
        }
    }

    fn item(&mut self) -> Parsed<Item> {
        let start = self.span();
        let visibility = self.visibility();
        let kind = self.item_kind(visibility)?;
        self.end_of_line()?;
        Ok(Item { visibility, kind, span: self.since(start) })
    }

    fn item_kind(&mut self, visibility: Visibility) -> Parsed<ItemKind> {
        if self.eat_word("import") {
            let mut path = vec![self.label("a module")?];
            while self.eat(".") {
                path.push(self.label("a module")?);
            }
            let last = &path[path.len() - 1];
            if STANDARD_MODULES.contains(&last.text.as_str()) {
                return Err(if path.len() == 1 {
                    Diag::new(last.span, format!("`{}` needs no import", last.text)).help("remove this line")
                } else {
                    Diag::new(last.span, format!("`{}` is already the name of a standard module", last.text)).help("rename the file")
                });
            }
            self.imports.push(last.text.clone());
            return Ok(ItemKind::Import(path));
        }
        if self.eat_word("const") {
            return self.constant();
        }
        if self.is_soft("type") {
            self.advance();
            let name = self.type_name("a type")?;
            self.expect("=")?;
            self.expect_word("distinct")?;
            return Ok(ItemKind::Distinct { name, base: self.ty()? });
        }
        if self.is_soft("data") {
            self.advance();
            return Ok(ItemKind::Data(self.type_decl(ParamsOf::Data)?));
        }
        if self.is_soft("entity") {
            self.advance();
            return Ok(ItemKind::Entity(self.type_decl(ParamsOf::Entity)?));
        }
        if self.is_soft("enum") {
            self.advance();
            return self.enumeration();
        }
        if self.is_soft("store") {
            self.advance();
            let name = self.type_name("a store")?;
            let version = if self.eat_word("version") { Some(self.version()?) } else { None };
            return Ok(ItemKind::Store { name, version, members: self.members()? });
        }
        if self.is_soft("trait") {
            self.advance();
            let name = self.type_name("a trait")?;
            let generics = self.type_params()?;
            let open = self.expect("{")?;
            return Ok(ItemKind::Trait { name, generics, functions: self.signatures(open, BodyRule::Optional) });
        }
        if self.is_soft("extend") || (self.is_word("extend") && self.ahead_is(1, "<")) {
            self.advance();
            let generics = self.type_params()?;
            let ty = self.ty()?;
            let traits = self.traits()?;
            return Ok(ItemKind::Extend { generics, ty, traits, members: self.members()? });
        }
        if self.is_soft_text("extern") {
            self.advance();
            let abi = self.text("the kind of foreign code")?;
            let library = if self.eat_word("from") { Some(self.text("the name of the library")?) } else { None };
            let open = self.expect("{")?;
            let entries = self.entries(open, |p| {
                let (start, before) = (p.span(), p.pos);
                let mut attributes = Vec::new();
                while p.eat("@") {
                    attributes.push(p.name("an attribute")?);
                }
                if p.is_soft("data") {
                    p.advance();
                    let decl = TypeDecl { foreign: Some(attributes), ..p.type_decl(ParamsOf::Foreign)? };
                    p.end_of_line()?;
                    p.extra.push(Item { visibility, kind: ItemKind::Data(decl), span: p.since(start) });
                    return Ok(None);
                }
                p.pos = before;
                let function = p.function_start(BodyRule::Foreign)?;
                if function.is_none() {
                    return Err(p.expected("a function"));
                }
                p.end_of_line()?;
                Ok(function)
            });
            return Ok(ItemKind::Extern { abi, library, functions: entries.into_iter().flatten().collect() });
        }
        if self.is_soft_text("test") {
            return self.test();
        }
        if self.is_soft("view") {
            return Ok(ItemKind::View(self.view()?));
        }
        if let Some(function) = self.function_start(BodyRule::Required)? {
            return Ok(ItemKind::Function(function));
        }
        if visibility != Visibility::Private {
            return Err(self.expected(&format!("a declaration after `{}`", visibility.word())));
        }
        Ok(ItemKind::Stmt(self.stmt()?))
    }

    fn constant(&mut self) -> Parsed<ItemKind> {
        let ty = self.ty()?;
        let Some(word) = self.word().map(String::from) else {
            return Err(self.expected("the name of the constant"));
        };
        if !is_constant_name(&word) {
            return Err(Diag::new(self.span(), "names of module constants are all capitals")
                .help(if word.chars().count() == 1 { "use two letters or more; a single capital is a type parameter".into() } else { format!("write `{}`", word.to_uppercase()) }));
        }
        let name = Name { text: word, span: self.advance() };
        self.expect("=")?;
        Ok(ItemKind::Const { ty, name, value: self.expr()? })
    }

    fn test(&mut self) -> Parsed<ItemKind> {
        self.advance();
        let name = self.plain_text("the name of the test")?;
        let mut inputs = Vec::new();
        if self.eat_word("for") {
            loop {
                inputs.push(self.param(ParamsOf::Function)?);
                if !self.eat(",") {
                    break;
                }
            }
        }
        Ok(ItemKind::Test { name, inputs, body: self.block()? })
    }

    fn traits(&mut self) -> Parsed<Vec<Type>> {
        let mut traits = Vec::new();
        if self.eat(":") {
            loop {
                traits.push(self.ty()?);
                if !self.eat(",") {
                    break;
                }
            }
        }
        Ok(traits)
    }

    /// `<T, U: Ord + Hash>`, if that comes next.
    fn type_params(&mut self) -> Parsed<Vec<Generic>> {
        if !self.eat("<") {
            return Ok(Vec::new());
        }
        self.list(">", |p| {
            let name = p.type_name("a type parameter")?;
            let mut bounds = Vec::new();
            if p.eat(":") {
                bounds.push(p.ty()?);
                while p.eat("+") {
                    bounds.push(p.ty()?);
                }
            }
            Ok(Generic { name, bounds })
        })
    }

    fn type_decl(&mut self, of: ParamsOf) -> Parsed<TypeDecl> {
        let name = self.type_name(if of != ParamsOf::Entity { "a data type" } else { "an entity" })?;
        let at = self.span();
        let generics = self.type_params()?;
        if !generics.is_empty() && of == ParamsOf::Foreign {
            return Err(Diag::new(at, "C has no type parameters").help("remove them"));
        }
        let header = if self.is_op("(") { self.params(of)? } else { Vec::new() };
        let traits = self.traits()?;
        let members = if self.is_op("{") { self.members()? } else { Vec::new() };
        Ok(TypeDecl { name, generics, header, traits, members, foreign: None })
    }

    fn enumeration(&mut self) -> Parsed<ItemKind> {
        enum Entry {
            Variant(Variant),
            Member(Member),
        }
        let name = self.type_name("an enum")?;
        let generics = self.type_params()?;
        let traits = self.traits()?;
        let open = self.expect("{")?;
        let entries = self.entries(open, |p| {
            // `Circle(...)` or `Draft` is a variant. `Float area` starts a member.
            let ends = p.ahead(1).new_line || ["(", ",", "}"].iter().any(|s| p.ahead_is(1, s));
            if p.word().is_some_and(is_type_name) && ends {
                let name = p.type_name("a variant")?;
                let fields = if p.is_op("(") { p.params(ParamsOf::Data)? } else { Vec::new() };
                if !p.eat(",") {
                    p.end_of_line()?;
                }
                return Ok(Entry::Variant(Variant { name, fields }));
            }
            p.member().map(Entry::Member)
        });
        let (mut variants, mut members) = (Vec::new(), Vec::new());
        for entry in entries {
            match entry {
                Entry::Variant(variant) => variants.push(variant),
                Entry::Member(member) => members.push(member),
            }
        }
        Ok(ItemKind::Enum { name, generics, traits, variants, members })
    }

    fn members(&mut self) -> Parsed<Vec<Member>> {
        let open = self.expect("{")?;
        Ok(self.within(Context::default(), |p| p.entries(open, Self::member)))
    }

    fn member(&mut self) -> Parsed<Member> {
        let start = self.span();
        if self.eat_word("pub") {
            let word = if self.eat_word("ext") { "pub ext" } else { "pub" };
            self.diags.push(Diag::new(start, "members can be used wherever their type can").help(format!("remove `{word}`")));
        }
        let kind = self.member_kind()?;
        self.end_of_line()?;
        Ok(Member { kind, span: self.since(start) })
    }

    fn member_kind(&mut self) -> Parsed<MemberKind> {
        if self.is_soft("table") {
            self.advance();
            return Ok(MemberKind::Table { ty: self.ty()?, name: self.name("a table")? });
        }
        if self.is_soft("many") {
            self.advance();
            let ty = self.ty()?;
            let name = self.name("a relationship")?;
            self.expect_word("by")?;
            return Ok(MemberKind::Many { ty, name, by: self.name("the linking field")? });
        }
        if self.is_soft_text("rule") {
            self.advance();
            let text = self.plain_text("the text of the rule")?;
            self.expect(":")?;
            return Ok(MemberKind::Rule { text, condition: self.expr()? });
        }
        if self.is_soft("action") {
            self.advance();
            let name = self.name("an action")?;
            let params = self.params(ParamsOf::Function)?;
            let when = if self.eat_word("when") { Some(self.expr()?) } else { None };
            let function = Function {
                pure: false,
                memo: None,
                attributes: Vec::new(),
                result: ResultType::Inferred,
                name,
                generics: Vec::new(),
                params,
                fails: Vec::new(),
                body: Some(Body::Block(self.block()?)),
                symbol: None,
                outs: Vec::new(),
            };
            return Ok(MemberKind::Action { function, when });
        }
        if self.is_soft("after") {
            self.advance();
            let action = self.name("an action")?;
            self.expect("(")?;
            let params = self.list(")", |p| p.name("a parameter of the action"))?;
            return Ok(MemberKind::After { action, params, body: Body::Block(self.within(Context::default(), Self::block)?) });
        }
        if self.is_word("upgrade") && matches!(self.ahead(1).tok, Tok::Int(_)) {
            self.advance();
            let version = self.version()?;
            let open = self.expect("{")?;
            let changes = self.within(Context::default(), |p| p.entries(open, Self::change));
            return Ok(MemberKind::Upgrade { version, changes });
        }
        if self.is_soft("expose") {
            self.advance();
            let mut paths = Vec::new();
            loop {
                let start = self.span();
                let mut path = vec![self.name("a field")?];
                while self.eat(".") {
                    path.push(self.name("a field")?);
                }
                if path.len() < 2 {
                    return Err(Diag::new(start, "`expose` needs a part of a related entity")
                        .help(format!("write something like `{}.name`", path[0].text)));
                }
                paths.push(path);
                if !self.eat(",") {
                    return Ok(MemberKind::Expose(paths));
                }
            }
        }
        if self.is_word("view") && (self.ahead_is(1, "{") || self.name_ahead(1).is_some()) {
            return Ok(MemberKind::View(self.view()?));
        }
        let lazy = if self.is_word("lazy") && matches!(self.ahead(1).tok, Tok::Word(_)) || self.is_word("lazy") && self.ahead_is(1, "(") { Some(self.advance()) } else { None };
        if lazy.is_none() && let Some(function) = self.function_start(BodyRule::Required)? {
            return Ok(MemberKind::Function(function));
        }
        if self.is_word("var") {
            return Err(Diag::new(self.span(), "a field states its type").help("write something like `Int count`"));
        }
        let Some(typed) = self.typed_name("a field") else {
            // Report why it is not a type, if that is the problem.
            self.ty()?;
            return Err(self.expected("the name of a field"));
        };
        let (ty, constant, name) = typed?;
        if self.eat("=>") {
            if constant {
                self.diags.push(Diag::new(name.span, "a computed property is never assigned").help("remove the `!`"));
            }
            return Ok(MemberKind::Computed { ty, name, value: self.expr()?, lazy });
        }
        if let Some(span) = lazy {
            return Err(Diag::new(span, "only a computed property can be `lazy`").help(format!("write something like `lazy Int {} => ...`", name.text)));
        }
        let value = if self.eat("=") { Some(self.expr()?) } else { None };
        if constant && value.is_none() {
            return Err(self.missing_value(&name));
        }
        Ok(MemberKind::Field { ty, constant, name, value })
    }

    fn version(&mut self) -> Parsed<Version> {
        let number = match &self.token().tok {
            Tok::Int(text) => text.parse().ok().filter(|n| *n > 0),
            _ => return Err(self.expected("the number of a version")),
        };
        let span = self.advance();
        let number = number.ok_or_else(|| Diag::new(span, "versions count from 1"))?;
        Ok(Version { number, span })
    }

    /// `rename Customer.mail to email`, `drop Customer.fax` or `Invoice.due = old => ...`
    fn change(&mut self) -> Parsed<Change> {
        let start = self.span();
        let is_word = |p: &Self, word: &str| p.is_word(word) && p.name_ahead(1).is_some();
        let (path, kind) = if is_word(self, "rename") {
            self.advance();
            let path = self.saved_path()?;
            self.expect_word("to")?;
            (path, ChangeKind::Rename(self.saved_type_name()?))
        } else if is_word(self, "drop") {
            self.advance();
            (self.saved_path()?, ChangeKind::Drop)
        } else {
            if self.word().is_none_or(|w| !w.starts_with(char::is_uppercase)) {
                return Err(self.expected("`rename`, `drop` or something like `Invoice.due = old => ...`"));
            }
            let path = self.saved_path()?;
            self.expect("=")?;
            (path, ChangeKind::Set(self.expr()?))
        };
        let span = self.since(start);
        self.end_of_line()?;
        Ok(Change { path, kind, span })
    }

    /// The name of a type, field or variant.
    fn saved_name(&mut self) -> Parsed<Name> {
        match self.word() {
            Some(word) if !RESERVED.contains(&word) => Ok(Name { text: word.into(), span: self.advance() }),
            _ => Err(self.expected("the name of a type, field or variant")),
        }
    }
    /// As `saved_name`, or the whole name of a type with type parameters, such as `Page<Int>`.
    fn saved_type_name(&mut self) -> Parsed<Name> {
        let start = self.span();
        let name = self.saved_name()?;
        if !self.eat("<") {
            return Ok(name);
        }
        let args = self.list(">", Self::ty)?;
        Ok(Name { text: named_text(&name.text, &args), span: self.since(start) })
    }
    fn saved_path(&mut self) -> Parsed<Vec<Name>> {
        let mut path = vec![self.saved_type_name()?];
        while self.eat(".") {
            path.push(self.saved_name()?);
        }
        Ok(path)
    }

    fn missing_value(&self, name: &Name) -> Diag {
        Diag::new(name.span, format!("the constant `{}` needs a value", name.text))
            .help("add `= ...`, or remove the `!` to make it a variable")
    }

    fn view(&mut self) -> Parsed<View> {
        self.expect_word("view")?;
        let (mut name, mut params) = (None, Vec::new());
        if !self.is("{") {
            name = Some(self.name("a view")?);
            params = self.params(ParamsOf::Function)?;
        }
        let body = self.within(Context { in_view: true, ..Context::default() }, Self::block)?;
        Ok(View { name, params, body })
    }

    // ------------------------------------------------------------ Functions

    fn signatures(&mut self, open: Span, rule: BodyRule) -> Vec<Function> {
        self.entries(open, |p| {
            let Some(function) = p.function_start(rule)? else {
                return Err(p.expected("a function"));
            };
            p.end_of_line()?;
            Ok(function)
        })
    }

    /// Reads a function if one starts here. Otherwise reads nothing.
    fn function_start(&mut self, rule: BodyRule) -> Parsed<Option<Function>> {
        let mut attributes = Vec::new();
        while self.eat("@") {
            attributes.push(self.name("an attribute")?);
        }
        let memo = self.memo()?;
        let start = self.pos;
        // In `pure (Int) => Int twice = ...`, it belongs to the type of a name.
        let may_be_type = memo.is_none() && attributes.is_empty() && self.is_word("pure") && (self.ahead_is(1, "(") || self.ahead_is(2, "("));
        let pure = self.is_soft("pure") || (self.is_word("pure") && (may_be_type || matches!(self.ahead(1).tok, Tok::Word(_))));
        if pure {
            self.advance();
        }
        let result = if self.eat_word("func") {
            ResultType::Inferred
        } else if self.eat_word("void") {
            ResultType::Void
        } else {
            let found = self.attempt(|p| {
                let (ty, constant, _) = p.typed_name("a function")?.ok()?;
                (!constant && (p.is_op("(") || p.is_op("<"))).then(|| (ty, p.pos))
            });
            match found {
                Some((ty, after_name)) => {
                    self.pos = after_name - 1;
                    ResultType::Type(ty)
                }
                None if may_be_type => {
                    self.pos = start;
                    return Ok(None);
                }
                None if pure || memo.is_some() || !attributes.is_empty() => return Err(self.expected("a function")),
                None => return Ok(None),
            }
        };
        let function = self.function(pure || memo.is_some(), attributes, result, rule)?;
        Ok(Some(Function { memo, ..function }))
    }

    /// Reads `memo` or `memo(most: 100)` before a function.
    fn memo(&mut self) -> Parsed<Option<usize>> {
        const MOST: usize = 10_000;
        if !self.is_word("memo") || self.ahead(1).new_line {
            return Ok(None);
        }
        if matches!(self.ahead(1).tok, Tok::Word(_)) {
            self.advance();
            return Ok(Some(MOST));
        }
        // Otherwise `memo` may be something of the program, such as a function that is called.
        let most = self.attempt(|p| {
            p.advance();
            if !p.eat("(") || !p.eat_word("most") || !p.eat(":") {
                return None;
            }
            let (Tok::Int(digits), span) = (p.token().tok.clone(), p.span()) else { return None };
            p.advance();
            (p.eat(")") && p.same_line() && p.word().is_some()).then_some((digits, span))
        });
        let Some((digits, span)) = most else { return Ok(None) };
        match digits.parse() {
            Ok(most) if most > 0 => Ok(Some(most)),
            _ => Err(Diag::new(span, "this is how many results to remember, so it is at least 1").help("leave it out to remember 10,000")),
        }
    }

    fn function(&mut self, pure: bool, attributes: Vec<Name>, result: ResultType, rule: BodyRule) -> Parsed<Function> {
        let name = self.name("a function")?;
        let generics = self.type_params()?;
        let (params, outs) = if rule == BodyRule::Foreign { self.foreign_params()? } else { (self.params(ParamsOf::Function)?, Vec::new()) };
        let fails_at = self.span();
        let fails = self.fails()?;
        if !fails.is_empty() && result == ResultType::Inferred {
            self.diags.push(
                Diag::new(fails_at, "`func` already infers the errors")
                    .help("remove `fails`, or replace `func` with the return type"),
            );
        }
        let has_body = self.is("{") || self.is("=>");
        if rule != BodyRule::Required && !(rule == BodyRule::Optional && has_body) {
            if has_body {
                return Err(Diag::new(self.span(), "only the signature belongs here").help("remove the body"));
            }
            let symbol = if rule == BodyRule::Foreign && self.eat("=") { Some(self.text("the name in C")?) } else { None };
            return Ok(Function { pure, memo: None, attributes, result, name, generics, params, fails, body: None, symbol, outs });
        }
        let body = if self.eat("=>") {
            Body::Expr(Box::new(self.expr()?))
        } else if self.is("{") {
            Body::Block(self.within(Context::default(), Self::block)?)
        } else {
            return Err(self.expected("`{` or `=>`"));
        };
        Ok(Function { pure, memo: None, attributes, result, name, generics, params, fails, body: Some(body), symbol: None, outs })
    }

    fn fails(&mut self) -> Parsed<Vec<Type>> {
        let mut fails = Vec::new();
        if self.eat_word("fails") {
            fails.push(self.ty()?);
            while self.eat("|") {
                fails.push(self.ty()?);
            }
        }
        Ok(fails)
    }

    fn params(&mut self, of: ParamsOf) -> Parsed<Vec<Param>> {
        self.expect("(")?;
        self.list(")", |p| p.param(of))
    }

    /// Parameters of a C function, some of which it fills in.
    fn foreign_params(&mut self) -> Parsed<(Vec<Param>, Vec<Out>)> {
        self.expect("(")?;
        let (mut params, mut outs) = (Vec::new(), Vec::new());
        self.list(")", |p| {
            if !p.eat_word("out") {
                let ways = [("in", Passing::In), ("ref", Passing::Ref), ("keep", Passing::Keep)];
                let passing = ways.iter().find(|(word, _)| p.eat_word(word)).map_or(Passing::Plain, |(_, way)| *way);
                let param = Param { passing, ..p.param(ParamsOf::Function)? };
                if passing == Passing::Ref {
                    let (ty, name) = (param.ty.clone(), param.name.clone());
                    outs.push(Out { ty, name, size: None, after: params.len(), changes: Some(params.len()) });
                }
                params.push(param);
                return Ok(());
            }
            let (ty, name) = (p.ty()?, p.name("a parameter")?);
            let size = if p.eat("[") {
                let size = p.name("the parameter with the size")?;
                p.expect("]")?;
                Some(size)
            } else {
                None
            };
            outs.push(Out { ty, name, size, after: params.len(), changes: None });
            Ok(())
        })?;
        Ok((params, outs))
    }

    fn param(&mut self, of: ParamsOf) -> Parsed<Param> {
        if self.word().is_some() && self.ahead_is(1, ":") {
            return Err(Diag::new(self.span(), "the type comes before the name").help("write something like `Int count`"));
        }
        let ty = self.ty()?;
        let mark = self.span();
        let constant = self.eat("!");
        if constant && of != ParamsOf::Entity {
            let what = if of != ParamsOf::Function { "`data` fields" } else { "parameters" };
            self.diags.push(Diag::new(mark, format!("{what} are always constant")).help("remove the `!`"));
        }
        let name = self.name(if of == ParamsOf::Function { "a parameter" } else { "a field" })?;
        let start = self.span();
        let room = if of == ParamsOf::Foreign && self.eat("[") {
            let Tok::Int(digits) = &self.token().tok else { return Err(self.expected("how much text fits, such as `128`")) };
            let size = digits.parse().unwrap_or(u32::MAX);
            self.advance();
            self.expect("]")?;
            Some((size, self.since(start)))
        } else {
            None
        };
        let default = if self.eat("=") { Some(self.expr()?) } else { None };
        Ok(Param { ty, constant, name, default, passing: Passing::Plain, room })
    }

    // ------------------------------------------------------------ Types

    /// Reads `Type name` or `Type! name` if that is what comes next. Otherwise reads nothing.
    fn typed_name(&mut self, what: &str) -> Option<Parsed<(Type, bool, Name)>> {
        self.attempt(|p| {
            let ty = p.ty().ok()?;
            let constant = p.eat("!");
            p.name_ahead(0)?;
            Some(p.name(what).map(|name| (ty, constant, name)))
        })
    }

    fn ty(&mut self) -> Parsed<Type> {
        self.deeper(Self::type_inner)
    }

    fn type_inner(&mut self) -> Parsed<Type> {
        let start = self.span();
        let pure = (self.ahead_is(1, "(") || (matches!(&self.ahead(1).tok, Tok::Word(w) if w == "sendable") && self.ahead_is(2, "("))) && self.eat_word("pure");
        let sendable = self.ahead_is(1, "(") && self.eat_word("sendable");
        let kind = if self.eat("(") {
            let mut parts = self.list(")", Self::ty)?;
            if self.eat("=>") {
                let result =
                    if self.eat_word("void") { ResultType::Void } else { ResultType::Type(self.ty()?) };
                TypeKind::Function { pure, sendable, params: parts, result: Box::new(result), fails: self.fails()? }
            } else if pure || sendable {
                let mark = if sendable { "sendable" } else { "pure" };
                return Err(self.expected(&format!("`=>`, because only functions are marked `{mark}`")));
            } else if parts.len() == 1 {
                parts.remove(0).kind
            } else if parts.is_empty() {
                return Err(self.expected("`=>` after `()`"));
            } else {
                TypeKind::Tuple(parts)
            }
        } else {
            self.named_type()?
        };
        let mut ty = Type { kind, span: self.since(start) };
        loop {
            if self.is_op("[") && self.ahead_is(1, "]") {
                self.advance();
                self.advance();
                ty = Type { kind: TypeKind::List(Box::new(ty)), span: self.since(start) };
            } else if self.is_op("?") && !matches!(ty.kind, TypeKind::Optional(_)) {
                self.advance();
                ty = Type { kind: TypeKind::Optional(Box::new(ty)), span: self.since(start) };
            } else if self.is_op("??") || self.is_op("?") {
                let span = self.advance();
                self.diags.push(Diag::new(span, "an optional cannot hold another optional").help("use a single `?`"));
            } else {
                return Ok(ty);
            }
        }
    }

    fn named_type(&mut self) -> Parsed<TypeKind> {
        let mut path: Vec<Name> = Vec::new();
        loop {
            let Some(word) = self.word().map(String::from) else {
                return Err(self.expected("a type"));
            };
            if RESERVED.contains(&word.as_str()) {
                return Err(self.expected("a type"));
            }
            let name = Name { text: word, span: self.advance() };
            let last = !self.is(".") || !matches!(self.ahead(1).tok, Tok::Word(_));
            let valid = is_type_name(&name.text);
            path.push(name);
            if !last {
                self.advance();
                continue;
            }
            if !valid {
                let name = &path[path.len() - 1];
                let diag = Diag::new(name.span, format!("`{}` is not a type", name.text));
                return Err(match known_type(&name.text) {
                    Some(known) => diag.help(format!("write `{known}`")),
                    None => diag.help("types start with a capital, as in `Invoice`"),
                });
            }
            break;
        }
        let args = if self.is_op("<") {
            self.advance();
            self.list(">", |p| {
                let start = p.span();
                let first = p.ty()?;
                if !p.is("|") {
                    return Ok(first);
                }
                let mut all = vec![first];
                while p.eat("|") {
                    all.push(p.ty()?);
                }
                Ok(Type { kind: TypeKind::AnyOf(all), span: p.since(start) })
            })?
        } else {
            Vec::new()
        };
        Ok(TypeKind::Named { path, args })
    }

    // ------------------------------------------------------------ Statements

    fn block(&mut self) -> Parsed<Block> {
        self.deeper(|p| {
            let open = p.expect("{")?;
            let context = Context { in_view: p.context.in_view, ..Context::default() };
            let stmts = p.within(context, |p| {
                p.entries(open, |p| {
                    let stmt = p.stmt()?;
                    p.end_of_line()?;
                    Ok(stmt)
                })
            });
            Ok(Block { stmts, span: p.since(open) })
        })
    }

    fn stmt(&mut self) -> Parsed<Stmt> {
        let start = self.span();
        let kind = self.stmt_kind()?;
        Ok(Stmt { kind, span: self.since(start) })
    }

    fn stmt_kind(&mut self) -> Parsed<StmtKind> {
        let start = self.span();
        match self.word() {
            Some("var") => {
                self.advance();
                let constant = self.eat("!");
                let names = if self.eat("(") {
                    self.list(")", |p| p.name("a variable"))?
                } else {
                    vec![self.name("a variable")?]
                };
                if !self.is("=") {
                    return Err(self.expected("`=`").help("`var` needs a value to take its type from"));
                }
                self.advance();
                return Ok(StmtKind::Declare { ty: None, constant, names, value: Some(self.expr()?) });
            }
            Some("for") => {
                self.advance();
                let variable = self.eat_word("var");
                let pattern = self.pattern()?;
                self.expect_word("in")?;
                let items = self.expr()?;
                return Ok(StmtKind::For { variable, pattern, items, body: self.block()? });
            }
            Some("parallel") if self.parallel_for_ahead() => return self.parallel_for(),
            Some("while") => {
                self.advance();
                let (name, condition) = self.condition()?;
                return Ok(StmtKind::While { name, condition, body: self.block()? });
            }
            Some("defer") => {
                self.advance();
                return Ok(StmtKind::Defer(if self.is("{") {
                    Body::Block(self.block()?)
                } else {
                    Body::Expr(Box::new(self.expr()?))
                }));
            }
            Some("assert") => {
                self.advance();
                let value = self.expr()?;
                let fails = if self.same_line() && self.eat_word("fails") { Some(self.ty()?) } else { None };
                return Ok(StmtKind::Assert { value, fails });
            }
            Some("return" | "fail" | "break" | "continue") => return Ok(StmtKind::Expr(self.jump()?)),
            Some("const") => {
                return Err(Diag::new(start, "`const` is only for constants outside functions")
                    .help("inside code, mark the type with `!`, as in `Int! limit = 10`"));
            }
            Some("func" | "void") => return Err(self.nested_function(start)),
            Some("let") if self.name_ahead(1).is_some() => {
                return Err(Diag::new(start, "there is no `let`")
                    .help("write `var! x = ...` for a constant or `var x = ...` for a variable"));
            }
            _ => {}
        }
        if self.is_soft("scope") && self.ahead_is(2, "{") {
            self.advance();
            let name = self.name("a scope")?;
            return Ok(StmtKind::Scope { name, body: self.block()? });
        }
        if self.is_soft("use") {
            let word = self.advance();
            let name = self.name("a resource")?;
            self.expect("=")?;
            let value = self.expr()?;
            // The word `use` stands for `close`, so that each part has a place of its own.
            let object = Box::new(Expr { kind: ExprKind::Name(name.text.clone()), span: name.span });
            let close = Name { text: "close".into(), span: word };
            let function = Box::new(Expr { kind: ExprKind::Member { object, name: close, optional: false }, span: word.to(name.span) });
            let call = Expr { kind: ExprKind::Call { function, types: Vec::new(), args: Vec::new() }, span: self.since(word) };
            return Ok(StmtKind::Use { name, value, close: Body::Expr(Box::new(call)) });
        }
        if let Some(typed) = self.typed_name("a variable") {
            let (ty, constant, name) = typed?;
            if self.is_op("(") {
                return Err(self.nested_function(start));
            }
            let value = if self.eat("=") { Some(self.expr()?) } else { None };
            if constant && value.is_none() {
                return Err(self.missing_value(&name));
            }
            return Ok(StmtKind::Declare { ty: Some(ty), constant, names: vec![name], value });
        }
        // As a statement, `if` and `match` end at their `}`.
        if self.is_word("if") {
            return Ok(StmtKind::Expr(self.if_expr()?));
        }
        if self.is_word("match") {
            return Ok(StmtKind::Expr(self.match_expr()?));
        }
        let expr = self.expr()?;
        self.after_expr(expr)
    }

    fn nested_function(&self, start: Span) -> Diag {
        Diag::new(start, "a function cannot be declared inside other code")
            .help("move it out, or use a closure such as `x => x + 1`")
    }

    /// Decides what a statement that started with an expression turned out to be.
    fn after_expr(&mut self, expr: Expr) -> Parsed<StmtKind> {
        if self.token().new_line {
            return Ok(StmtKind::Expr(expr));
        }
        let ops = [
            ("=", AssignOp::Set),
            ("+=", AssignOp::Add),
            ("-=", AssignOp::Sub),
            ("*=", AssignOp::Mul),
            ("/=", AssignOp::Div),
        ];
        if let Some((_, op)) = ops.into_iter().find(|(symbol, _)| self.is(symbol)) {
            let is_place = matches!(
                expr.kind,
                ExprKind::Name(_) | ExprKind::Member { optional: false, .. } | ExprKind::Index { .. }
            );
            if !is_place {
                return Err(Diag::new(expr.span, "only a variable, a field or an element can be assigned"));
            }
            self.advance();
            return Ok(StmtKind::Assign { place: expr, op, value: self.expr()? });
        }
        if self.is("{") {
            let widget = match &expr.kind {
                ExprKind::Name(name) => is_type_name(name),
                ExprKind::Call { .. } => true,
                _ => false,
            };
            if widget && self.context.in_view {
                return Ok(StmtKind::Widget { widget: expr, children: self.block()? });
            }
            if widget {
                return Err(Diag::new(self.span(), "only views can contain widget blocks")
                    .help("put this in `view name() { ... }`"));
            }
        }
        if let ExprKind::Name(name) = &expr.kind {
            if self.is(":") {
                return Err(Diag::new(expr.span, "the type comes before the name")
                    .help(format!("write something like `Int {name} = ...`")));
            }
            if let (Some(known), true) = (known_type(name), self.word().is_some() || self.is("?") || self.is("!")) {
                return Err(Diag::new(expr.span, format!("`{name}` is not a type")).help(format!("write `{known}`")));
            }
        }
        Ok(StmtKind::Expr(expr))
    }

    // ------------------------------------------------------------ Expressions

    fn make(&self, start: Span, kind: ExprKind) -> Expr {
        Expr { kind, span: self.since(start) }
    }

    fn expr(&mut self) -> Parsed<Expr> {
        self.deeper(|p| match p.closure_params() {
            Some((params, types)) => p.closure(params, types),
            None => p.fallback(),
        })
    }

    /// Reads `x =>`, `(a, b) =>` or `(Int a, Int b) =>` if a closure starts here.
    fn closure_params(&mut self) -> Option<(Vec<Name>, Vec<Type>)> {
        if self.context.in_guard {
            return None;
        }
        self.attempt(|p| {
            let start = p.span();
            if !p.eat("(") {
                let name = p.name("a parameter").ok()?;
                return p.eat("=>").then(|| (vec![name], Vec::new()));
            }
            let mut types = Vec::new();
            let params = p
                .list(")", |p| match p.typed_name("a parameter") {
                    Some(typed) => {
                        let (ty, constant, name) = typed?;
                        if constant {
                            let mark = Span::new(ty.span.end, ty.span.end + 1);
                            p.diags.push(Diag::new(mark, "parameters are always constant").help("remove the `!`"));
                        }
                        types.push(ty);
                        Ok(name)
                    }
                    None => p.name("a parameter"),
                })
                .ok()?;
            let end = p.since(start);
            if !p.eat("=>") {
                return None;
            }
            if !types.is_empty() && types.len() != params.len() {
                p.diags.push(Diag::new(end, "only some of these parameters have a type").help("state the types of all of them, or of none"));
                types.clear();
            }
            Some((params, types))
        })
    }

    fn closure(&mut self, params: Vec<Name>, types: Vec<Type>) -> Parsed<Expr> {
        let start = types.first().map(|t| t.span).or(params.first().map(|p| p.span)).unwrap_or(self.span());
        let body = if self.is("{") {
            Body::Block(self.within(Context::default(), Self::block)?)
        } else {
            Body::Expr(Box::new(self.expr()?))
        };
        Ok(self.make(start, ExprKind::Closure { params, types, body: Box::new(body) }))
    }

    fn is_jump(&self) -> bool {
        matches!(self.word(), Some("return" | "fail" | "break" | "continue"))
    }

    fn jump(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let kind = if self.eat_word("break") {
            ExprKind::Break
        } else if self.eat_word("continue") {
            ExprKind::Continue
        } else if self.eat_word("fail") {
            ExprKind::Fail(Box::new(self.expr()?))
        } else {
            self.expect_word("return")?;
            let ends = !self.same_line()
                || self.at_end()
                || self.is_word("else")
                || ["}", ")", "]", ",", ";"].iter().any(|s| self.is(s));
            ExprKind::Return(if ends { None } else { Some(Box::new(self.expr()?)) })
        };
        Ok(self.make(start, kind))
    }

    fn jump_or_value(&mut self) -> Parsed<Expr> {
        if self.is_jump() { self.jump() } else { self.or() }
    }

    fn fallback(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let mut value = self.or()?;
        loop {
            if self.is_op("??") {
                self.advance();
                let fallback = Box::new(self.jump_or_value()?);
                value = self.make(start, ExprKind::Fallback { value: Box::new(value), fallback });
            } else if self.is_word("catch") && self.same_line() {
                self.advance();
                let kind = if self.name_ahead(0).is_some() && self.ahead_is(1, "{") {
                    let error = self.name("the error")?;
                    ExprKind::CatchBlock { value: Box::new(value), error, body: self.block()? }
                } else {
                    let fallback = Box::new(self.jump_or_value()?);
                    ExprKind::Catch { value: Box::new(value), fallback }
                };
                value = self.make(start, kind);
            } else {
                return Ok(value);
            }
        }
    }

    fn binary(&self, start: Span, op: BinaryOp, left: Expr, right: Expr) -> Expr {
        self.make(start, ExprKind::Binary { op, left: Box::new(left), right: Box::new(right) })
    }

    fn or(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let mut left = self.and()?;
        while self.same_line() && self.eat_word("or") {
            let right = self.and()?;
            left = self.binary(start, BinaryOp::Or, left, right);
        }
        Ok(left)
    }

    fn and(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let mut left = self.not()?;
        while self.same_line() && self.eat_word("and") {
            let right = self.not()?;
            left = self.binary(start, BinaryOp::And, left, right);
        }
        Ok(left)
    }

    fn not(&mut self) -> Parsed<Expr> {
        let start = self.span();
        if self.eat_word("not") {
            let value = Box::new(self.deeper(Self::not)?);
            return Ok(self.make(start, ExprKind::Unary { op: UnaryOp::Not, value }));
        }
        self.comparison()
    }

    fn operator(&mut self, ops: &[(&str, BinaryOp)]) -> Option<BinaryOp> {
        let (_, op) = ops.iter().find(|(symbol, _)| self.is_op(symbol))?;
        self.advance();
        Some(*op)
    }

    fn comparison(&mut self) -> Parsed<Expr> {
        let ops = [
            ("==", BinaryOp::Equal),
            ("!=", BinaryOp::NotEqual),
            ("<=", BinaryOp::LessEqual),
            (">=", BinaryOp::GreaterEqual),
            ("<", BinaryOp::Less),
            (">", BinaryOp::Greater),
        ];
        let start = self.span();
        let left = self.range()?;
        let Some(op) = self.operator(&ops) else { return Ok(left) };
        let right = self.range()?;
        let second = self.span();
        if self.operator(&ops).is_some() {
            return Err(Diag::new(second, "comparisons cannot be chained").help("join them with `and`"));
        }
        Ok(self.binary(start, op, left, right))
    }

    /// `a..<b` or `a..=b`
    fn range(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let first = self.sum()?;
        let Some(inclusive) = self.range_mark()? else { return Ok(first) };
        let end = Some(Box::new(self.sum()?));
        Ok(self.make(start, ExprKind::Range { start: Some(Box::new(first)), end, inclusive }))
    }

    /// Reads `..<` or `..=`, and says whether it includes the end. Leaves the `..` of `items[1..]`.
    fn range_mark(&mut self) -> Parsed<Option<bool>> {
        if self.is_op("..") && !self.ahead_is(1, "]") {
            return Err(Diag::new(self.span(), "`..` does not say whether the end is part of the range")
                .help("write `..<` to leave it out or `..=` to include it"));
        }
        let inclusive = self.is("..=");
        if !self.is_op("..<") && !self.is_op("..=") {
            return Ok(None);
        }
        self.advance();
        Ok(Some(inclusive))
    }

    /// What is between `[` and `]` after a value: an index, a key, or a range that may miss one end.
    fn index(&mut self) -> Parsed<Expr> {
        let at = self.span();
        if self.is("..") {
            return Err(self.expected("a value").help("write `items[1..]` or `items[..<3]` for a part of a list"));
        }
        if let Some(inclusive) = self.range_mark()? {
            let end = Some(Box::new(self.sum()?));
            return Ok(self.make(at, ExprKind::Range { start: None, end, inclusive }));
        }
        let first = self.expr()?;
        if self.eat("..") {
            return Ok(self.make(at, ExprKind::Range { start: Some(Box::new(first)), end: None, inclusive: false }));
        }
        Ok(first)
    }

    fn sum(&mut self) -> Parsed<Expr> {
        let ops = [
            ("+", BinaryOp::Add),
            ("-", BinaryOp::Sub),
            ("+%", BinaryOp::AddWrap),
            ("-%", BinaryOp::SubWrap),
        ];
        let start = self.span();
        let mut left = self.product()?;
        while let Some(op) = self.operator(&ops) {
            let right = self.product()?;
            left = self.binary(start, op, left, right);
        }
        Ok(left)
    }

    fn product(&mut self) -> Parsed<Expr> {
        let ops =
            [("*", BinaryOp::Mul), ("/", BinaryOp::Div), ("%", BinaryOp::Rem), ("*%", BinaryOp::MulWrap)];
        let start = self.span();
        let mut left = self.unary()?;
        while let Some(op) = self.operator(&ops) {
            let right = self.unary()?;
            left = self.binary(start, op, left, right);
        }
        Ok(left)
    }

    fn unary(&mut self) -> Parsed<Expr> {
        let start = self.span();
        if self.eat("-") {
            let value = Box::new(self.deeper(Self::unary)?);
            return Ok(self.make(start, ExprKind::Unary { op: UnaryOp::Negate, value }));
        }
        if self.eat_word("try") {
            let value = Box::new(self.deeper(Self::unary)?);
            return Ok(self.make(start, ExprKind::Try(value)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let mut value = self.primary()?;
        loop {
            let object = |value| Box::new(value);
            if self.is_op("(") {
                let args = self.args()?;
                value = self.make(start, ExprKind::Call { function: object(value), types: Vec::new(), args });
            } else if self.is_op("[") {
                self.advance();
                let index = self.in_brackets(|p| {
                    let index = p.index()?;
                    p.expect("]")?;
                    Ok(index)
                })?;
                value = self.make(start, ExprKind::Index { object: object(value), index: Box::new(index) });
            } else if (self.is(".") || self.is("?.")) && self.continues_with_member() {
                let optional = self.is("?.");
                self.advance();
                let Some(word) = self.word().map(String::from) else {
                    return Err(self.expected("a name after the dot"));
                };
                let name = Name { text: word, span: self.advance() };
                value = self.make(start, ExprKind::Member { object: object(value), name, optional });
            } else if self.is_op("<") {
                let Some(types) = self.attempt(|p| {
                    p.advance();
                    let types = p.list(">", Self::ty).ok()?;
                    p.is_op("(").then_some(types)
                }) else {
                    return Ok(value);
                };
                let args = self.args()?;
                value = self.make(start, ExprKind::Call { function: object(value), types, args });
            } else if self.is_word("with") && self.same_line() {
                self.advance();
                self.expect("{")?;
                let fields = self.list("}", |p| {
                    let mut path = vec![p.label("a field")?];
                    while p.eat(".") {
                        path.push(p.label("a field")?);
                    }
                    p.expect(":")?;
                    Ok((path, p.expr()?))
                })?;
                value = self.make(start, ExprKind::With { object: object(value), fields });
            } else {
                return Ok(value);
            }
        }
    }

    /// A line starting with `.name` continues the line before. One starting with `.Name` is a new match case.
    fn continues_with_member(&self) -> bool {
        self.same_line()
            || matches!(&self.ahead(1).tok, Tok::Word(w) if !w.starts_with(char::is_uppercase))
    }

    fn args(&mut self) -> Parsed<Vec<Arg>> {
        self.expect("(")?;
        let mut labelled = false;
        self.list(")", |p| {
            let mut label = None;
            if p.word().is_some() && p.ahead_is(1, ":") {
                label = Some(p.label("an argument")?);
                p.advance();
                labelled = true;
            } else if labelled {
                return Err(Diag::new(p.span(), "this argument needs a label")
                    .help("after the first labelled argument, all of them are labelled"));
            }
            Ok(Arg { label, value: p.expr()? })
        })
    }

    /// `parallel for` or `parallel(at_once: 4) for`
    fn parallel_for_ahead(&self) -> bool {
        let is_word = |i: usize, word: &str| matches!(&self.ahead(i).tok, Tok::Word(w) if w == word);
        is_word(1, "for") || (self.ahead_is(1, "(") && is_word(2, "at_once") && self.ahead_is(3, ":") && !self.taken.iter().any(|t| t == "parallel"))
    }

    fn parallel_for(&mut self) -> Parsed<StmtKind> {
        let word = self.advance();
        let at_once = if self.is("(") {
            let at = self.span();
            let mut args = self.args()?;
            match (args.pop(), args.is_empty()) {
                (Some(Arg { label: Some(label), value }), true) if label.text == "at_once" => Some(value),
                _ => return Err(Diag::new(at, "`parallel for` takes only `at_once`").help("write `parallel(at_once: 4) for x in items`")),
            }
        } else {
            None
        };
        self.expect_word("for")?;
        if self.is_word("var") {
            return Err(Diag::new(self.span(), "the elements cannot be changed in a `parallel for`").help("use `parallel_map`, which gives a new list"));
        }
        let pattern = self.pattern()?;
        self.expect_word("in")?;
        let items = self.expr()?;
        let body = self.block()?;
        // What is not written in the source gets empty places inside the word `parallel`, each another one.
        let place = |i: usize| Span::new(word.start + i, word.start + i);
        let element = Name { text: format!("element {}", word.start), span: place(1) };
        let one = Expr { kind: ExprKind::List(vec![Expr { kind: ExprKind::Name(element.text.clone()), span: place(2) }]), span: place(3) };
        let each = Stmt { span: body.span, kind: StmtKind::For { variable: false, pattern, items: one, body } };
        let body = Box::new(Body::Block(Block { stmts: vec![each], span: place(4) }));
        let work = Expr { kind: ExprKind::Closure { params: vec![element], types: Vec::new(), body }, span: place(0) };
        Ok(StmtKind::ParallelFor { items, at_once, work })
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let kind = match self.token().tok.clone() {
            Tok::Int(text) => {
                self.advance();
                ExprKind::Int(text)
            }
            Tok::Float(text) => {
                self.advance();
                ExprKind::Float(text)
            }
            Tok::Char(c) => {
                self.advance();
                ExprKind::Char(c)
            }
            Tok::Str(parts) => {
                self.advance();
                ExprKind::Str(self.string(parts, start)?)
            }
            Tok::Word(word) => match word.as_str() {
                "true" | "false" => {
                    self.advance();
                    ExprKind::Bool(word == "true")
                }
                "none" => {
                    self.advance();
                    ExprKind::None
                }
                "self" => {
                    self.advance();
                    ExprKind::SelfValue
                }
                "if" => return self.if_expr(),
                "match" => return self.match_expr(),
                "unsafe" => {
                    self.advance();
                    ExprKind::Unsafe(self.block()?)
                }
                "parallel" if matches!(self.ahead(1).tok, Tok::Sym("(")) && !self.taken.contains(&word) => {
                    self.advance();
                    let works = self.args()?.into_iter().map(|arg| match arg.label {
                        Some(label) => Err(Diag::new(label.span, "`parallel` takes no labels").help("leave it out")),
                        None => {
                            // The closure gets the empty place before the value, so that it is not confused with one written there.
                            let span = Span::new(arg.value.span.start, arg.value.span.start);
                            Ok(Expr { kind: ExprKind::Closure { params: Vec::new(), types: Vec::new(), body: Box::new(Body::Expr(Box::new(arg.value))) }, span })
                        }
                    });
                    ExprKind::Parallel(works.collect::<Parsed<_>>()?)
                }
                "null" | "nil" => {
                    return Err(Diag::new(start, format!("there is no `{word}`")).help("write `none`"));
                }
                "return" | "fail" | "break" | "continue" => {
                    return Err(Diag::new(start, format!("`{word}` cannot be used as a value here"))
                        .help("it can stand alone or follow `??`, `catch` or `=>` in a match"));
                }
                _ if RESERVED.contains(&word.as_str()) => return Err(self.expected("a value")),
                _ => {
                    self.advance();
                    // `storage.load` is one name, because a module is not a value.
                    match &self.ahead(1).tok {
                        Tok::Word(part)
                            if self.is(".")
                                && self.imports.contains(&word)
                                && (part.starts_with(char::is_uppercase) || !self.taken.contains(&word)) =>
                        {
                            let full = format!("{word}.{part}");
                            self.advance();
                            self.advance();
                            ExprKind::Name(full)
                        }
                        _ => ExprKind::Name(word),
                    }
                }
            },
            Tok::Sym(".") => {
                self.advance();
                ExprKind::Variant(self.type_name("a variant")?)
            }
            Tok::Sym("(") => {
                self.advance();
                let mut parts = self.list(")", Self::expr)?;
                match parts.len() {
                    0 => return Err(Diag::new(self.since(start), "`()` is not a value").help("a closure is `() => ...`")),
                    1 => return Ok(Expr { kind: parts.remove(0).kind, span: self.since(start) }),
                    _ => ExprKind::Tuple(parts),
                }
            }
            Tok::Sym("[") => {
                self.advance();
                self.list_or_map()?
            }
            Tok::Sym("!") => {
                return Err(Diag::new(start, "`!` is not an operator").help("write `not`"));
            }
            Tok::Sym("+") => {
                return Err(self.expected("a value").help("to add one to a variable, write `x += 1`"));
            }
            _ => return Err(self.expected("a value")),
        };
        Ok(self.make(start, kind))
    }

    fn list_or_map(&mut self) -> Parsed<ExprKind> {
        if self.is(":") && self.ahead_is(1, "]") {
            self.advance();
            self.advance();
            return Ok(ExprKind::Map(Vec::new()));
        }
        let mut is_map = None;
        let entries = self.list("]", |p| {
            let key = p.expr()?;
            let value = if p.is(":") {
                p.advance();
                Some(p.expr()?)
            } else {
                None
            };
            if *is_map.get_or_insert(value.is_some()) != value.is_some() {
                return Err(Diag::new(key.span, "this mixes list elements with map entries"));
            }
            Ok((key, value))
        })?;
        Ok(if is_map == Some(true) {
            ExprKind::Map(entries.into_iter().filter_map(|(k, v)| Some((k, v?))).collect())
        } else {
            ExprKind::List(entries.into_iter().map(|(k, _)| k).collect())
        })
    }

    fn string(&mut self, parts: Vec<StrTok>, at: Span) -> Parsed<Vec<StrPart>> {
        parts
            .into_iter()
            .map(|part| match part {
                StrTok::Text(text) => Ok(StrPart::Text(text)),
                StrTok::Code(tokens) if tokens.len() == 1 => {
                    let end = tokens[0].span;
                    Err(Diag::new(Span::new(end.start.max(at.start + 1) - 1, end.end + 1), "there is no value between `{` and `}`")
                        .help("write `\\{` for a literal brace"))
                }
                StrTok::Code(tokens) => {
                    let outer = std::mem::replace(&mut self.tokens, tokens);
                    let outer_pos = std::mem::replace(&mut self.pos, 0);
                    let context = Context { in_brackets: true, ..Context::default() };
                    let result = self.within(context, |p| {
                        let value = p.expr()?;
                        if p.at_end() { Ok(value) } else { Err(p.expected("`}`")) }
                    });
                    self.tokens = outer;
                    self.pos = outer_pos;
                    result.map(StrPart::Expr)
                }
            })
            .collect()
    }

    fn block_expr(&mut self) -> Parsed<Expr> {
        let block = self.block()?;
        Ok(Expr { span: block.span, kind: ExprKind::Block(block) })
    }

    fn if_expr(&mut self) -> Parsed<Expr> {
        self.deeper(|p| {
            let start = p.expect_word("if")?;
            let (name, condition) = p.condition()?;
            let condition = Box::new(condition);
            let then = p.block()?;
            let otherwise = if p.eat_word("else") {
                Some(Box::new(if p.is_word("if") { p.if_expr()? } else { p.block_expr()? }))
            } else {
                None
            };
            Ok(p.make(start, ExprKind::If { name, condition, then, otherwise }))
        })
    }

    /// What follows `if` or `while`: a condition, or `var! name = value`.
    fn condition(&mut self) -> Parsed<(Option<Name>, Expr)> {
        let start = self.span();
        let name = if self.eat_word("var") {
            if !self.eat("!") {
                return Err(Diag::new(start, "a name made in a condition is always constant").help("write `var!`"));
            }
            let name = self.name("a constant")?;
            self.expect("=")?;
            Some(name)
        } else {
            None
        };
        let value = self.expr()?;
        if self.is("=") {
            return Err(Diag::new(self.span(), "`=` assigns a value").help("write `==` to compare"));
        }
        Ok((name, value))
    }

    fn match_expr(&mut self) -> Parsed<Expr> {
        self.deeper(|p| {
            let start = p.expect_word("match")?;
            let value = Box::new(p.expr()?);
            let open = p.expect("{")?;
            let context = Context { in_view: p.context.in_view, ..Context::default() };
            let arms = p.within(context, |p| p.entries(open, Self::arm));
            Ok(p.make(start, ExprKind::Match { value, arms }))
        })
    }

    fn arm(&mut self) -> Parsed<Arm> {
        let pattern = self.pattern()?;
        let guard = if self.eat_word("if") {
            Some(self.within(Context { in_guard: true, ..self.context }, Self::expr)?)
        } else {
            None
        };
        self.expect("=>")?;
        let body = if self.is("{") {
            self.block_expr()?
        } else if self.is_jump() {
            self.jump()?
        } else {
            self.expr()?
        };
        if !self.eat(",") {
            self.end_of_line()?;
        }
        Ok(Arm { pattern, guard, body })
    }

    fn pattern(&mut self) -> Parsed<Pattern> {
        self.deeper(|p| {
            let start = p.span();
            let kind = p.pattern_kind()?;
            Ok(Pattern { kind, span: p.since(start) })
        })
    }

    fn pattern_kind(&mut self) -> Parsed<PatternKind> {
        if self.eat("(") {
            return Ok(PatternKind::Tuple(self.list(")", Self::pattern)?));
        }
        if self.eat("[") {
            return self.list_pattern();
        }
        if self.eat(".") {
            let name = self.type_name("a variant")?;
            return Ok(PatternKind::Variant { ty: None, name, fields: self.variant_fields()? });
        }
        let literal = matches!(self.token().tok, Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::Char(_))
            || matches!(self.word(), Some("true" | "false" | "none"));
        if literal {
            let value = self.primary()?;
            if matches!(&value.kind, ExprKind::Str(parts) if parts.iter().any(|p| matches!(p, StrPart::Expr(_)))) {
                return Err(Diag::new(value.span, "a pattern cannot contain `{...}`"));
            }
            return self.literal_or_range(value);
        }
        if self.is("-") {
            let value = self.number()?;
            return self.literal_or_range(value);
        }
        if self.is_word("_") {
            self.advance();
            return Ok(PatternKind::Any);
        }
        if self.word().is_some_and(is_type_name) || (self.name_ahead(0).is_some() && self.ahead_is(1, ".")) {
            return self.type_pattern();
        }
        Ok(PatternKind::Name(self.name("a pattern")?.text))
    }

    /// A number in a pattern, which may be negative.
    fn number(&mut self) -> Parsed<Expr> {
        let start = self.span();
        let negative = self.eat("-");
        if !matches!(self.token().tok, Tok::Int(_) | Tok::Float(_)) {
            return Err(self.expected("a number"));
        }
        let value = self.primary()?;
        Ok(if negative { self.make(start, ExprKind::Unary { op: UnaryOp::Negate, value: Box::new(value) }) } else { value })
    }

    fn literal_or_range(&mut self, value: Expr) -> Parsed<PatternKind> {
        let Some(inclusive) = self.range_mark()? else { return Ok(PatternKind::Literal(Box::new(value))) };
        if !matches!(value.kind, ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Unary { .. }) {
            return Err(Diag::new(value.span, "a range goes from one number to another"));
        }
        Ok(PatternKind::Range { start: Box::new(value), end: Box::new(self.number()?), inclusive })
    }

    /// The rest of `[a, b]` or `[first, ..rest]`.
    fn list_pattern(&mut self) -> Parsed<PatternKind> {
        let (mut before, mut after) = (Vec::new(), Vec::new());
        let mut rest: Option<Rest> = None;
        self.list("]", |p| {
            let start = p.span();
            if !p.eat("..") {
                let part = p.pattern()?;
                if rest.is_some() { after.push(part) } else { before.push(part) }
                return Ok(());
            }
            let name = if p.is(",") || p.is("]") { None } else { Some(p.name("the remaining elements")?) };
            let span = p.since(start);
            if rest.is_some() {
                return Err(Diag::new(span, "a list pattern has at most one `..`").help("it would not be clear which elements each one stands for"));
            }
            rest = Some(Rest { name: name.filter(|n| n.text != "_"), span });
            Ok(())
        })?;
        Ok(PatternKind::List { before, rest, after })
    }

    /// `IoError e`, `Point(x, y)` or `Shape.Circle(r)`
    fn type_pattern(&mut self) -> Parsed<PatternKind> {
        let ty = self.ty()?;
        if self.name_ahead(0).is_some() {
            return Ok(PatternKind::Typed { ty, name: self.name("a pattern")? });
        }
        // A module has a lowercase name, so `shapes.Point(x)` opens a type and `Shape.Point(x)` a variant.
        let is_type = matches!(&ty.kind, TypeKind::Named { path, .. } if path[..path.len() - 1].iter().all(|n| !is_type_name(&n.text)));
        if is_type && self.is_op("(") {
            return Ok(PatternKind::Data { ty, fields: self.variant_fields()? });
        }
        if let TypeKind::Named { mut path, args } = ty.kind {
            let name = path.pop().expect("a type path is never empty");
            if path.is_empty() {
                return Err(Diag::new(name.span, format!("`{}` alone is not a pattern", name.text))
                    .help(format!("write `.{0}` for a variant, or `{0} value` or `{0}(...)` for a type", name.text)));
            }
            let span = path[0].span.to(path[path.len() - 1].span);
            let ty = Some(Type { kind: TypeKind::Named { path, args }, span });
            return Ok(PatternKind::Variant { ty, name, fields: self.variant_fields()? });
        }
        Err(self.expected("a name after the type"))
    }

    fn variant_fields(&mut self) -> Parsed<Vec<Pattern>> {
        if self.is_op("(") {
            self.advance();
            return self.list(")", Self::pattern);
        }
        Ok(Vec::new())
    }
}
