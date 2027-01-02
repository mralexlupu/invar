//! Versions of a store, and the steps from one to the next.
//!
//! A released version is described by plain lines, which `sorrel release` keeps in a file next to the source.
//! Each step is planned by comparing two such descriptions. The types of older versions are made from them too,
//! so that code in a step can use a type that the source no longer has.

use super::*;

const VERSIONS_START: &str =
    "# The released versions of each store. `sorrel release` adds to this file.\n# Commit it with the source, and do not edit it.\n";

/// The versions of a store, for the program that runs.
pub(crate) struct Upgrades<'a> {
    pub version: u32,
    /// How many versions are released. The current one may be among them.
    released: u32,
    is_opened: bool,
    /// The current version, with its rules.
    lines: Vec<String>,
    /// What a file saved by each older version says about its types.
    pub shapes: Vec<Vec<String>>,
    /// The first turns version 1 into version 2.
    pub steps: Vec<Step<'a>>,
}

pub(crate) struct Step<'a> {
    pub entities: Vec<EntityStep<'a>>,
    /// By the old type.
    pub values: HashMap<usize, ValueStep<'a>>,
}

/// How each row of an old table becomes one of a new table.
pub(crate) struct EntityStep<'a> {
    pub ty: usize,
    /// `None` if the table is dropped.
    pub to: Option<(String, Vec<(String, Source<'a>)>)>,
}

#[derive(Clone)]
pub(crate) enum Source<'a> {
    /// The value of this old field.
    Old(usize),
    Expr(StepExpr<'a>),
    /// The default that this field has now: type, variant and field.
    Default(usize, Option<usize>, usize),
    Nothing,
}

/// The right side of `Invoice.due = ...`
#[derive(Clone, Copy)]
pub(crate) struct StepExpr<'a> {
    pub value: &'a Expr,
    /// Written `old => ...`.
    pub takes_old: bool,
}

pub(crate) struct ValueStep<'a> {
    pub to: usize,
    pub whole: Option<StepExpr<'a>>,
    pub fields: Vec<Source<'a>>,
    /// For each old variant: what replaces it, or its new place and fields.
    pub variants: Vec<VariantStep<'a>>,
}

pub(crate) enum VariantStep<'a> {
    Replace(StepExpr<'a>),
    Keep(usize, Vec<Source<'a>>),
}

// ---------------------------------------------------------------- Descriptions

#[derive(Clone, Copy, Debug, PartialEq)]
enum DeclKind {
    Entity,
    Data,
    Enum,
    Distinct,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    name: String,
    ty: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Decl {
    name: String,
    kind: DeclKind,
    /// For a distinct type: `value`.
    fields: Vec<Part>,
    variants: Vec<(String, Vec<Part>)>,
    rules: Vec<String>,
}

/// The saved types of one version.
struct Model {
    decls: Vec<Decl>,
}

impl Model {
    fn read(lines: &[String]) -> Option<Model> {
        let mut decls: Vec<Decl> = Vec::new();
        for line in lines {
            let new = |name: &str, kind| Decl { name: name.into(), kind, fields: Vec::new(), variants: Vec::new(), rules: Vec::new() };
            if let Some(rest) = line.strip_prefix("rule ") {
                let (owner, condition) = rest.split_once(": ")?;
                decls.iter_mut().find(|d| d.name == owner)?.rules.push(condition.into());
            } else if let Some(name) = line.strip_prefix("entity ") {
                decls.push(new(name, DeclKind::Entity));
            } else if let Some(name) = line.strip_prefix("data ") {
                decls.push(new(name, DeclKind::Data));
            } else if let Some(name) = line.strip_prefix("enum ") {
                decls.push(new(name, DeclKind::Enum));
            } else if let Some(rest) = line.strip_prefix("distinct ") {
                let (name, ty) = rest.split_once(": ")?;
                let value = Part { name: "value".into(), ty: ty.into() };
                decls.push(Decl { fields: vec![value], ..new(name, DeclKind::Distinct) });
            } else {
                let (path, ty) = line.split_once(": ").map_or((line.as_str(), None), |(path, ty)| (path, Some(ty)));
                let path: Vec<&str> = path.split('.').collect();
                let decl = decls.iter_mut().find(|d| d.name == path[0])?;
                match (path.as_slice(), ty) {
                    ([_, field], Some(ty)) => decl.fields.push(Part { name: field.to_string(), ty: ty.into() }),
                    ([_, variant], None) => decl.variants.push((variant.to_string(), Vec::new())),
                    ([_, variant, field], Some(ty)) => {
                        let (_, fields) = decl.variants.iter_mut().find(|(n, _)| n == variant)?;
                        fields.push(Part { name: field.to_string(), ty: ty.into() });
                    }
                    _ => return None,
                }
            }
        }
        // A type that cannot be read would fit everywhere later.
        let names = decls.iter().map(|d| (d.name.clone(), Ty::Named(0))).collect();
        let good = |parts: &[Part]| parts.iter().all(|p| read_type(&p.ty, &names) != Ty::Unknown);
        decls.iter().all(|d| good(&d.fields) && d.variants.iter().all(|(_, f)| good(f))).then_some(Model { decls })
    }

    fn find(&self, name: &str) -> Option<&Decl> {
        self.decls.iter().find(|d| d.name == name)
    }

    /// Whether the path leads to a type, variant or field.
    fn has(&self, path: &[Name]) -> bool {
        let Some(decl) = self.find(&path[0].text) else { return false };
        let field = |fields: &[Part], name: &Name| fields.iter().any(|f| f.name == name.text);
        match path {
            [_] => true,
            [_, part] => decl.variants.iter().any(|(n, _)| *n == part.text) || (decl.kind != DeclKind::Distinct && field(&decl.fields, part)),
            [_, variant, part] => decl.variants.iter().any(|(n, f)| *n == variant.text && field(f, part)),
            _ => false,
        }
    }

    /// Whether a type means exactly the same in both. Entities only need the same name.
    fn same_type(&self, other: &Model, ty: &str, seen: &mut Vec<String>) -> bool {
        names_in(ty).into_iter().all(|word| {
            if seen.iter().any(|s| s == word) {
                return true;
            }
            seen.push(word.into());
            match (self.find(word), other.find(word)) {
                (None, None) => true,
                (Some(a), Some(b)) if a.kind == DeclKind::Entity || b.kind == DeclKind::Entity => a.kind == b.kind,
                (Some(a), Some(b)) => {
                    let mut all = a.fields.iter().chain(a.variants.iter().flat_map(|(_, f)| f));
                    a.kind == b.kind && a.fields == b.fields && a.variants == b.variants && all.all(|f| self.same_type(other, &f.ty, seen))
                }
                _ => false,
            }
        })
    }

    /// Whether a type is or holds one of these, not counting what links lead to.
    fn reaches(&self, ty: &str, wanted: &[&str], seen: &mut Vec<String>) -> bool {
        names_in(ty).into_iter().any(|name| {
            if wanted.contains(&name) {
                return true;
            }
            if seen.iter().any(|s| s == name) {
                return false;
            }
            seen.push(name.into());
            let Some(decl) = self.find(name).filter(|d| d.kind != DeclKind::Entity) else { return false };
            decl.fields.iter().chain(decl.variants.iter().flat_map(|(_, f)| f)).any(|f| self.reaches(&f.ty, wanted, seen))
        })
    }

    /// The entities that a type mentions, also deep inside.
    fn entities_in(&self, ty: &str, seen: &mut Vec<String>, out: &mut Vec<String>) {
        for word in names_in(ty) {
            if seen.iter().any(|s| s == word) {
                continue;
            }
            seen.push(word.into());
            let Some(decl) = self.find(word) else { continue };
            if decl.kind == DeclKind::Entity {
                out.push(word.into());
                continue;
            }
            for field in decl.fields.iter().chain(decl.variants.iter().flat_map(|(_, f)| f)) {
                self.entities_in(&field.ty, seen, out);
            }
        }
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// What a written type starts with: a name, with its `< >` if it has type parameters that the program declares.
fn first_name(ty: &str) -> &str {
    let end = ty.find(|c: char| !is_word(c)).unwrap_or(ty.len());
    if !ty[end..].starts_with('<') || ["Map", "Entry", "Set", "Id"].contains(&&ty[..end]) || COLLECTIONS.iter().any(|(name, ..)| *name == &ty[..end]) {
        return &ty[..end];
    }
    let mut depth = 0;
    for (i, c) in ty.char_indices().skip_while(|(i, _)| *i < end) {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return &ty[..=i];
        }
    }
    ty
}

/// The names of the types in a written type, such as `Page<Int>`, `Int` and `Book`.
fn names_in(ty: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = ty;
    while let Some(start) = rest.find(is_word) {
        rest = &rest[start..];
        out.push(first_name(rest));
        // What is inside the `< >` comes next.
        rest = &rest[rest.find(|c: char| !is_word(c)).unwrap_or(rest.len())..];
    }
    out
}

fn rename_types(ty: &str, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = ty;
    while let Some(start) = rest.find(is_word) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let whole = first_name(rest);
        let word = &rest[..rest.find(|c: char| !is_word(c)).unwrap_or(rest.len())];
        let (found, length) = match names.get(whole) {
            Some(name) => (name.as_str(), whole.len()),
            None => (names.get(word).map_or(word, String::as_str), word.len()),
        };
        out.push_str(found);
        rest = &rest[length..];
    }
    out + rest
}

/// Reads a type as `show_type` writes it.
struct TypeReader<'t> {
    rest: &'t str,
    names: &'t HashMap<String, Ty>,
}

impl TypeReader<'_> {
    fn eat(&mut self, part: &str) -> bool {
        let rest = self.rest.trim_start().strip_prefix(part);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }
    fn read(&mut self) -> Option<Ty> {
        let mut ty = if self.eat("(") {
            let mut parts = vec![self.read()?];
            while self.eat(",") {
                parts.push(self.read()?);
            }
            if !self.eat(")") {
                return None;
            }
            Ty::Tuple(parts)
        } else {
            self.rest = self.rest.trim_start();
            let word = first_name(self.rest).to_string();
            if word.is_empty() {
                return None;
            }
            self.rest = &self.rest[word.len()..];
            match word.as_str() {
                "Int" => Ty::Int,
                "Float" => Ty::Float,
                "Bool" => Ty::Bool,
                "String" => Ty::Str,
                "Char" => Ty::Char,
                "Decimal" => Ty::Decimal,
                "Date" => Ty::Date,
                // The program can have types with these names.
                "Duration" if !self.names.contains_key(&word) => Ty::Duration,
                "Instant" if !self.names.contains_key(&word) => Ty::Instant,
                "Map" | "Entry" => {
                    self.eat("<").then_some(())?;
                    let key = Box::new(self.read()?);
                    self.eat(",").then_some(())?;
                    let value = Box::new(self.read()?);
                    self.eat(">").then_some(())?;
                    if word == "Map" { Ty::Map(key, value) } else { Ty::Entry(key, value) }
                }
                "Set" => {
                    self.eat("<").then_some(())?;
                    let element = Box::new(self.read()?);
                    self.eat(">").then_some(())?;
                    Ty::Set(element)
                }
                name if let Some((_, id, params)) = COLLECTIONS.iter().find(|(n, ..)| *n == name) => {
                    let mut args = Vec::new();
                    for i in 0..params.len() {
                        self.eat(if i == 0 { "<" } else { "," }).then_some(())?;
                        args.push(self.read()?);
                    }
                    self.eat(">").then_some(())?;
                    Ty::Generic(*id, args)
                }
                "Id" => {
                    self.eat("<").then_some(())?;
                    let entity = self.read()?;
                    self.eat(">").then_some(())?;
                    Ty::Id(entity.id()?, entity.args().to_vec())
                }
                _ => match SIZED.iter().find(|(n, ..)| *n == word) {
                    Some((name, ..)) => Ty::Sized(name),
                    None => self.names.get(&word)?.clone(),
                },
            }
        };
        loop {
            if self.eat("[]") {
                ty = Ty::List(Box::new(ty));
            } else if self.eat("?") {
                ty = ty.optional();
            } else {
                return Some(ty);
            }
        }
    }
}

struct Record {
    store: String,
    version: u32,
    lines: Vec<String>,
}

/// Reads the versions file. Fails with the number of the first line that makes no sense.
fn read_versions(text: &str) -> Result<Vec<Record>, usize> {
    let mut out: Vec<Record> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.starts_with(' ') {
            out.last_mut().ok_or(i + 1)?.lines.push(trimmed.into());
            continue;
        }
        let words: Vec<&str> = trimmed.split(' ').collect();
        let ["store", store, "version", version] = words.as_slice() else { return Err(i + 1) };
        let version = version.parse().map_err(|_| i + 1)?;
        // Each store's versions follow each other without gaps.
        if version != out.iter().filter(|r| r.store == *store).count() as u32 + 1 {
            return Err(i + 1);
        }
        out.push(Record { store: store.to_string(), version, lines: Vec::new() });
    }
    out.iter_mut().for_each(|record| rename_money(&mut record.lines));
    Ok(out)
}

/// `Decimal` was called `Money` at first. This changes older descriptions, unless they have their own `Money`.
pub(crate) fn rename_money(lines: &mut [String]) {
    if lines.iter().any(|l| ["entity Money", "data Money", "enum Money"].contains(&l.as_str()) || l.starts_with("distinct Money: ")) {
        return;
    }
    let names = HashMap::from([("Money".to_string(), "Decimal".to_string())]);
    for line in lines.iter_mut().filter(|l| !l.starts_with("rule ")) {
        if let Some((path, ty)) = line.split_once(": ") {
            *line = format!("{path}: {}", rename_types(ty, &names));
        }
    }
}

/// Adds the current versions to the text of the versions file.
pub(crate) fn release(program: &Program, versions: &str) -> (String, Vec<(String, u32)>) {
    let mut stores: Vec<_> = program.upgrades.iter().filter(|(_, u)| u.is_opened).collect();
    stores.sort_by_key(|(id, _)| **id);
    let mut text = if versions.trim().is_empty() { VERSIONS_START.to_string() } else { versions.to_string() };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let mut added = Vec::new();
    for (id, upgrades) in stores {
        if upgrades.released == upgrades.version {
            continue;
        }
        let name = &program.types[*id].name;
        text += &format!("\nstore {name} version {}\n", upgrades.version);
        for line in &upgrades.lines {
            text += &format!("  {line}\n");
        }
        added.push((name.clone(), upgrades.version));
    }
    (text, added)
}

// ---------------------------------------------------------------- Plans

/// Where a new field's value comes from. The numbers are places in the old fields and in the list of changes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Origin {
    Old(usize),
    Set(usize),
    New,
}

/// How a new type comes from an old one.
#[derive(Default)]
struct DeclPlan {
    /// Its place in the old model. `None` for a new type.
    old: Option<usize>,
    whole: Option<usize>,
    fields: Vec<Origin>,
    /// For each new variant: the old one, and its fields.
    variants: Vec<(Option<usize>, Vec<Origin>)>,
    /// For each old variant that is replaced: the change that does it.
    replaced: HashMap<usize, usize>,
}

impl DeclPlan {
    /// Whether this leaves values of the old type as they are, apart from what is inside their fields.
    fn is_same(&self, old: &Decl) -> bool {
        let same = |fields: &[Origin], count: usize| fields.len() == count && fields.iter().enumerate().all(|(i, f)| *f == Origin::Old(i));
        let variants = self.variants.iter().enumerate().all(|(i, (from, fields))| *from == Some(i) && same(fields, old.variants[i].1.len()));
        self.whole.is_none() && self.replaced.is_empty() && same(&self.fields, old.fields.len()) && self.variants.len() == old.variants.len() && variants
    }
}

struct Problem {
    /// `None` for the whole step.
    span: Option<Span>,
    message: String,
    help: Option<String>,
}

struct Planner<'m> {
    old: &'m Model,
    new: &'m Model,
    changes: &'m [Change],
    used: Vec<bool>,
    /// New names of old types.
    names: HashMap<String, String>,
    /// The version that this step makes.
    version: u32,
    problems: Vec<Problem>,
}

impl Planner<'_> {
    fn problem(&mut self, span: Option<Span>, message: String, help: Option<String>) {
        self.problems.push(Problem { span, message, help });
    }

    fn change(&mut self, path: &str, fits: impl Fn(&ChangeKind) -> bool) -> Option<usize> {
        let found = self.changes.iter().position(|c| fits(&c.kind) && path_text(&c.path) == path)?;
        self.used[found] = true;
        Some(found)
    }
    fn set(&mut self, path: &str) -> Option<usize> {
        self.change(path, |k| matches!(k, ChangeKind::Set(_)))
    }
    fn dropped(&mut self, path: &str) -> bool {
        self.change(path, |k| *k == ChangeKind::Drop).is_some()
    }
    fn renamed(&mut self, path: &str) -> Option<(String, Span)> {
        let found = self.change(path, |k| matches!(k, ChangeKind::Rename(_)))?;
        let ChangeKind::Rename(to) = &self.changes[found].kind else { return None };
        Some((to.text.clone(), to.span))
    }

    fn plan(&mut self) -> Vec<DeclPlan> {
        let (old, new) = (self.old, self.new);
        for decl in &old.decls {
            if let Some((to, span)) = self.renamed(&decl.name) {
                if new.find(&to).is_none() {
                    self.problem(Some(span), format!("version {} has no type `{to}`", self.version), None);
                } else if old.find(&to).is_some() {
                    self.problem(Some(span), format!("version {} already had a `{to}`", self.version - 1), None);
                }
                self.names.insert(decl.name.clone(), to);
            }
        }
        let mut plans: Vec<DeclPlan> = new.decls.iter().map(|_| DeclPlan::default()).collect();
        for (i, decl) in old.decls.iter().enumerate() {
            let dropped = self.dropped(&decl.name);
            // `Selection<Book>` has another name too if `Book` has.
            let name = rename_types(&decl.name, &self.names);
            let Some(place) = new.decls.iter().position(|d| d.name == name) else {
                // A field that used another kind of type has changed too, and that is reported there.
                if decl.kind == DeclKind::Entity && !dropped && !self.names.contains_key(&decl.name) {
                    let help = format!("add `drop {0}` or `rename {0} to ...` to `upgrade {1}`", decl.name, self.version);
                    self.problem(None, format!("the entity `{}` of version {} is gone", decl.name, self.version - 1), Some(help));
                }
                continue;
            };
            if dropped {
                self.still_there(&decl.name);
            }
            plans[place] = self.plan_decl(i, decl, &new.decls[place]);
        }
        for (i, change) in self.changes.iter().enumerate() {
            if self.used[i] {
                continue;
            }
            let path = path_text(&change.path);
            let is_set = matches!(change.kind, ChangeKind::Set(_));
            let (model, version) = if is_set { (self.new, self.version) } else { (self.old, self.version - 1) };
            let twice = self.changes[..i].iter().any(|c| {
                path_text(&c.path) == path && matches!(c.kind, ChangeKind::Set(_)) == is_set
            });
            let message = if twice {
                format!("`{path}` is changed twice")
            } else if !model.has(&change.path) {
                format!("version {version} has no `{path}`")
            } else if is_set && change.path.len() == 1 && model.find(&path).is_some_and(|d| d.kind == DeclKind::Entity) {
                format!("`{path}` is an entity, so set its fields one by one")
            } else {
                format!("there is no saved `{path}` that this could change")
            };
            self.problem(Some(change.span), message, None);
        }
        plans
    }

    fn still_there(&mut self, path: &str) {
        let span = self.changes.iter().find(|c| c.kind == ChangeKind::Drop && path_text(&c.path) == path).map(|c| c.span);
        self.problem(span, format!("version {} still has `{path}`", self.version), None);
    }

    fn plan_decl(&mut self, i: usize, old: &Decl, new: &Decl) -> DeclPlan {
        let mut plan = DeclPlan { old: Some(i), ..DeclPlan::default() };
        if new.kind != DeclKind::Entity && old.kind != DeclKind::Entity {
            plan.whole = self.set(&new.name);
        }
        if plan.whole.is_some() {
            return plan;
        }
        if old.kind != new.kind || (new.kind == DeclKind::Distinct && rename_types(&old.fields[0].ty, &self.names) != new.fields[0].ty) {
            let help = format!("add `{} = old => ...` to `upgrade {}`", new.name, self.version);
            self.problem(None, format!("`{}` is another kind of type than in version {}", new.name, self.version - 1), Some(help));
            return plan;
        }
        if new.kind == DeclKind::Distinct {
            plan.fields = vec![Origin::Old(0)];
            return plan;
        }
        plan.fields = self.plan_fields(&old.fields, &new.fields, &old.name, &new.name);
        plan.variants = vec![(None, Vec::new()); new.variants.len()];
        for (i, (name, fields)) in old.variants.iter().enumerate() {
            let path = format!("{}.{name}", old.name);
            // A replaced variant is named as in the old version, since the new one may not have it.
            let replaced = self.set(&path).or_else(|| self.set(&format!("{}.{name}", new.name)));
            if let Some(change) = replaced {
                plan.replaced.insert(i, change);
                continue;
            }
            let renamed = self.renamed(&path);
            let to = renamed.as_ref().map_or(name, |(to, _)| to).clone();
            match new.variants.iter().position(|(n, _)| *n == to) {
                Some(place) if plan.variants[place].0.is_some() => {
                    self.problem(renamed.map(|(_, span)| span), format!("two variants of `{}` become `{to}`", old.name), None);
                }
                Some(place) => {
                    let fields = self.plan_fields(fields, &new.variants[place].1, &path, &format!("{}.{to}", new.name));
                    plan.variants[place] = (Some(i), fields);
                }
                None => match renamed {
                    Some((to, span)) => self.problem(Some(span), format!("`{}` has no variant `{to}`", new.name), None),
                    None => {
                        let help = format!("add `rename {path} to ...` or `{path} = old => ...` to `upgrade {}`", self.version);
                        self.problem(None, format!("the variant `{path}` of version {} is gone", self.version - 1), Some(help));
                    }
                },
            }
        }
        plan
    }

    fn plan_fields(&mut self, old: &[Part], new: &[Part], old_owner: &str, new_owner: &str) -> Vec<Origin> {
        let mut out = vec![Origin::New; new.len()];
        for (i, field) in new.iter().enumerate() {
            if let Some(change) = self.set(&format!("{new_owner}.{}", field.name)) {
                out[i] = Origin::Set(change);
            }
        }
        for (i, field) in old.iter().enumerate() {
            let path = format!("{old_owner}.{}", field.name);
            if self.dropped(&path) {
                if new.iter().any(|f| f.name == field.name && f.ty == rename_types(&field.ty, &self.names)) {
                    self.still_there(&path);
                }
                continue;
            }
            let renamed = self.renamed(&path);
            let to = renamed.as_ref().map_or(&field.name, |(to, _)| to).clone();
            let new_path = format!("{new_owner}.{to}");
            match new.iter().position(|f| f.name == to) {
                Some(place) => match out[place] {
                    Origin::Old(_) => self.problem(renamed.map(|(_, span)| span), format!("two fields become `{new_path}`"), None),
                    Origin::Set(_) => {}
                    Origin::New if rename_types(&field.ty, &self.names) == new[place].ty => out[place] = Origin::Old(i),
                    Origin::New => {
                        let help = format!("add `{new_path} = old => ...` to `upgrade {}`", self.version);
                        let message = format!("`{new_path}` is `{}`, but was `{}` in version {}", new[place].ty, field.ty, self.version - 1);
                        self.problem(None, message, Some(help));
                    }
                },
                None => match renamed {
                    Some((to, span)) => self.problem(Some(span), format!("`{new_owner}` has no field `{to}`"), None),
                    None => {
                        let help = format!("add `drop {path}` or `rename {path} to ...` to `upgrade {}`", self.version);
                        self.problem(None, format!("the field `{path}` of version {} is gone", self.version - 1), Some(help));
                    }
                },
            }
        }
        out
    }
}

fn path_text(path: &[Name]) -> String {
    path.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join(".")
}

/// Everything about one step, before its code is checked.
struct Draft<'a> {
    plans: Vec<DeclPlan>,
    changes: &'a [Change],
}

/// Follows a field that is new in version `at` to the current version. Fails if it is gone or replaced on the way.
fn survives(drafts: &[Draft], at: usize, mut decl: usize, variant: Option<usize>, mut field: usize) -> Option<(usize, Option<usize>, usize)> {
    let mut variant = variant;
    for draft in &drafts[at..] {
        let next = draft.plans.iter().position(|p| p.old == Some(decl) && p.whole.is_none())?;
        let plan = &draft.plans[next];
        let fields = match variant {
            None => &plan.fields,
            Some(v) => {
                let place = plan.variants.iter().position(|(old, _)| *old == Some(v))?;
                variant = Some(place);
                &plan.variants[place].1
            }
        };
        field = fields.iter().position(|f| *f == Origin::Old(field))?;
        decl = next;
    }
    Some((decl, variant, field))
}

/// The first line that only one of two descriptions has, and whether it is the first one's.
fn difference<'l>(a: &'l [String], b: &'l [String]) -> Option<(&'l str, bool)> {
    let only = |a: &'l [String], b: &[String]| a.iter().find(|l| !b.contains(l)).map(String::as_str);
    only(a, b).map(|l| (l, true)).or_else(|| only(b, a).map(|l| (l, false)))
}

// ---------------------------------------------------------------- Checking

impl<'a> Checker<'a> {
    /// Remembers which type a name stands for.
    pub(super) fn note_type(&mut self, span: Span, ty: &Ty) {
        if let Ty::Named(id) = ty {
            self.globals.insert(span, Global::Type(*id));
        }
    }

    pub(super) fn check_upgrades(&mut self, sources: &'a Sources) {
        // Mistakes in the types would only be repeated here.
        if !self.errors.is_empty() {
            return;
        }
        let records = match read_versions(&sources.versions) {
            Ok(records) => records,
            Err(line) => {
                let message = format!("line {line} of the file with released versions makes no sense");
                return self.error_help(Span::default(), message, "restore it from an earlier commit");
            }
        };
        let mut seen: HashSet<&str> = HashSet::new();
        for item in sources.modules.iter().flat_map(|m| &m.file.items) {
            let ItemKind::Store { name, version, members } = &item.kind else { continue };
            let Some(id) = self.type_id(name) else { continue };
            let module = self.types[id].module;
            self.enter(module);
            if !seen.insert(&name.text) {
                let help = "files and released versions are recognised by the name of their store, so choose another";
                self.error_help(name.span, format!("another module already has a store named `{}`", name.text), help);
                continue;
            }
            let records: Vec<&Record> = records.iter().filter(|r| r.store == name.text).collect();
            let mut steps: Vec<(Version, &'a [Change])> = Vec::new();
            for member in members {
                if let MemberKind::Upgrade { version, changes } = &member.kind {
                    steps.push((*version, changes));
                }
            }
            self.check_store_versions(sources, id, name, *version, &records, &steps);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_store_versions(
        &mut self,
        sources: &Sources,
        id: usize,
        name: &'a Name,
        version: Option<Version>,
        records: &[&Record],
        steps: &[(Version, &'a [Change])],
    ) {
        let saved = match saved_types(&self.types, id) {
            Ok(saved) => saved,
            Err(problem) => {
                if version.is_some() || !records.is_empty() || !steps.is_empty() {
                    self.error_help(name.span, problem, "a store with versions must be one that can be saved");
                }
                return;
            }
        };
        let span = version.map_or(name.span, |v| v.span);
        let number = version.map_or(1, |v| v.number);
        let released = records.len() as u32;
        let store = &name.text;
        let described = describe_types(&self.types, &saved);
        let mut lines: Vec<String> = described.iter().map(|(line, _)| line.clone()).collect();
        lines.extend(self.rule_lines(sources, &saved));

        if number < released {
            let help = format!("write `store {store} version {released}`, or a later one");
            return self.error_help(span, format!("version {released} of `{store}` is already released"), help);
        }
        if number > released + 1 {
            let help = format!("run `sorrel release` with the code of version {}, or go back to that version", released + 1);
            return self.error_help(span, format!("version {} of `{store}` was never released", number - 1), help);
        }
        if number == released
            && let Some((line, is_new)) = difference(&lines, &records[records.len() - 1].lines)
        {
            let what = line.strip_prefix("rule ").map_or(format!("`{line}`"), |rule| format!("the rule `{rule}`"));
            let message = if is_new { format!("{what} is new since version {released} of `{store}` was released") } else { format!("version {released} of `{store}` was released with {what}") };
            let help = format!("write `store {store} version {}`, so that `open` upgrades saved data", released + 1);
            return self.error_help(span, message, help);
        }
        let mut last = 1;
        for (step, _) in steps {
            if step.number == 1 || step.number > number {
                let message = if number == 1 { format!("`{store}` has only version 1") } else { format!("the upgrade steps of `{store}` are 2 to {number}") };
                return self.error_help(step.span, message, format!("write `store {store} version {}`, or remove this step", step.number.max(2)));
            }
            if step.number <= last {
                return self.error(step.span, "upgrade steps are in order, and there is one for each version");
            }
            last = step.number;
        }

        let mut models = Vec::new();
        for record in &records[..number as usize - 1] {
            let Some(model) = Model::read(&record.lines) else {
                let message = format!("the file with released versions is damaged in version {} of `{store}`", record.version);
                return self.error_help(span, message, "restore it from an earlier commit");
            };
            models.push(model);
        }
        let Some(current) = Model::read(&lines) else { return };
        models.push(current);

        let errors = self.errors.len();
        let mut drafts: Vec<Draft<'a>> = Vec::new();
        for (i, pair) in models.windows(2).enumerate() {
            let to = i as u32 + 2;
            let step = steps.iter().find(|(v, _)| v.number == to);
            let changes = step.map_or(&[][..], |(_, changes)| *changes);
            let mut planner = Planner {
                old: &pair[0],
                new: &pair[1],
                changes,
                used: vec![false; changes.len()],
                names: HashMap::new(),
                version: to,
                problems: Vec::new(),
            };
            let plans = planner.plan();
            let at = step.map_or(span, |(v, _)| v.span);
            for problem in planner.problems {
                let diag = Diag::new(problem.span.unwrap_or(at), problem.message);
                self.errors.push(match problem.help {
                    Some(help) => diag.help(help),
                    None => diag,
                });
            }
            if step.is_none() {
                self.check_new_rules(&pair[0], &pair[1], &plans, to, span);
            }
            drafts.push(Draft { plans, changes });
        }
        if self.errors.len() > errors {
            return;
        }
        self.saved_names = saved.iter().map(|ty| (show_type(&self.types, ty), ty.clone())).collect();
        let mut done = Vec::new();
        for i in 0..drafts.len() {
            let at = steps.iter().find(|(v, _)| v.number as usize == i + 2).map_or(span, |(v, _)| v.span);
            done.push(self.check_step(&models, &drafts, i, at));
        }
        let shapes = records[..number as usize - 1]
            .iter()
            .map(|r| r.lines.iter().filter(|l| !l.starts_with("rule ")).cloned().collect())
            .collect();
        let is_opened = self.opened.contains(&id);
        self.upgrades.insert(id, Upgrades { version: number, released, is_opened, lines, shapes, steps: done });
    }

    /// One line for each rule of the saved types.
    fn rule_lines(&self, sources: &Sources, saved: &[Ty]) -> Vec<String> {
        let mut out = Vec::new();
        for item in sources.modules.iter().flat_map(|m| &m.file.items) {
            let (ItemKind::Entity(TypeDecl { name, members, .. }) | ItemKind::Data(TypeDecl { name, members, .. }) | ItemKind::Store { name, members, .. }) = &item.kind else { continue };
            let id = self.type_id(name);
            for ty in saved.iter().filter(|t| t.id() == id) {
                for member in members {
                    if let MemberKind::Rule { condition, .. } = &member.kind {
                        let text = sources.text_at(condition.span);
                        out.push(format!("rule {}: {}", show_type(&self.types, ty), text.split_whitespace().collect::<Vec<_>>().join(" ")));
                    }
                }
            }
        }
        out
    }

    fn check_new_rules(&mut self, old: &Model, new: &Model, plans: &[DeclPlan], version: u32, span: Span) {
        for (decl, plan) in new.decls.iter().zip(plans) {
            let Some(before) = plan.old.map(|i| &old.decls[i]) else { continue };
            for rule in decl.rules.iter().filter(|r| !before.rules.contains(r)) {
                let message = format!("`{}` has a new rule, and saved data may break it: `{rule}`", decl.name);
                self.error_help(span, message, format!("add `upgrade {version} {{ }}`, with changes that make old data fit if needed"));
            }
        }
    }

    fn add_type(&mut self, name: &str, version: u32, kind: TypeKindInfo<'a>) -> usize {
        self.types.push(TypeInfo { name: name.into(), version: Some(version), generics: Vec::new(), module: self.module, visibility: Visibility::External, kind, foreign: None });
        self.types.len() - 1
    }

    /// Makes the types of a version. `names` already holds its entities. A type that `reuse` knows is not made again.
    fn make_types(&mut self, model: &Model, version: u32, names: &mut HashMap<String, Ty>, reuse: &dyn Fn(&Decl) -> Option<Ty>) {
        let mut made = Vec::new();
        for decl in model.decls.iter().filter(|d| d.kind != DeclKind::Entity) {
            let ty = reuse(decl).unwrap_or_else(|| {
                let id = self.add_type(&decl.name, version, TypeKindInfo::Data(Vec::new()));
                made.push((id, decl));
                Ty::Named(id)
            });
            names.insert(decl.name.clone(), ty);
        }
        for (id, decl) in made {
            let fields = |parts: &[Part]| -> Vec<ParamInfo> { params_of(parts, names) };
            self.types[id].kind = match decl.kind {
                DeclKind::Enum => TypeKindInfo::Enum(decl.variants.iter().map(|(n, f)| (n.clone(), fields(f))).collect()),
                DeclKind::Distinct => TypeKindInfo::Distinct(read_type(&decl.fields[0].ty, names)),
                _ => TypeKindInfo::Data(fields(&decl.fields)),
            };
        }
    }

    /// Checks the code of the step from `models[i]` to the next one.
    fn check_step(&mut self, models: &[Model], drafts: &[Draft<'a>], i: usize, at: Span) -> Step<'a> {
        let (old, new, current) = (&models[i], &models[i + 1], &models[models.len() - 1]);
        let Draft { plans, changes } = &drafts[i];
        let version = i as u32 + 1;
        let type_names = self.names.types.clone();
        let saved_names = self.saved_names.clone();
        // Types without entities that never changed since are the program's own types.
        let own = |model: &Model, decl: &Decl| {
            let mut entities = Vec::new();
            model.entities_in(&decl.name, &mut Vec::new(), &mut entities);
            let same = entities.is_empty() && model.same_type(current, &decl.name, &mut Vec::new());
            same.then(|| saved_names.get(&decl.name).cloned()).flatten()
        };
        // A value does not know what its type parameters stand for, so `Page<Int>` and `Page<String>` can only be the
        // program's own type together if the step leaves both as they are. Otherwise each gets a type for this step.
        let stays = |place: usize, decl: &Decl| {
            plans.iter().zip(&new.decls).any(|(plan, to)| plan.old == Some(place) && plan.is_same(decl) && own(new, to).is_some())
        };
        let apart: Vec<&str> = old.decls.iter().enumerate().filter(|(i, d)| d.name.contains('<') && d.kind != DeclKind::Entity && !stays(*i, d)).map(|(_, d)| d.name.as_str()).collect();

        let mut old_names: HashMap<String, Ty> = HashMap::new();
        for decl in old.decls.iter().filter(|d| d.kind == DeclKind::Entity) {
            // An open type parameter in `in_tables` stands for every type.
            let info = EntityInfo { in_tables: vec![Ty::Param(String::new())], ..EntityInfo::default() };
            let id = self.add_type(&decl.name, version, TypeKindInfo::Entity(info));
            old_names.insert(decl.name.clone(), Ty::Named(id));
        }
        self.make_types(old, version, &mut old_names, &|decl| own(old, decl).filter(|_| !old.reaches(&decl.name, &apart, &mut Vec::new())));
        for decl in old.decls.iter().filter(|d| d.kind == DeclKind::Entity) {
            let header = params_of(&decl.fields, &old_names);
            let fields = header.iter().map(|p| Field { name: p.name.clone(), ty: p.ty.clone(), constant: false }).collect();
            let Some(id) = old_names[&decl.name].id() else { continue };
            self.types[id].kind =
                TypeKindInfo::Entity(EntityInfo { in_tables: vec![Ty::Param(String::new())], header, fields, ..EntityInfo::default() });
        }

        // While a step runs, links lead to the old entities, under their new names.
        let mut new_names: HashMap<String, Ty> = HashMap::new();
        for (decl, plan) in new.decls.iter().zip(plans).filter(|(d, _)| d.kind == DeclKind::Entity) {
            let ty = match plan.old {
                Some(before) if old.decls[before].kind == DeclKind::Entity => old_names[&old.decls[before].name].clone(),
                _ => Ty::Named(self.add_type(&decl.name, version + 1, TypeKindInfo::Entity(EntityInfo { in_tables: vec![Ty::Param(String::new())], ..EntityInfo::default() }))),
            };
            new_names.insert(decl.name.clone(), ty);
        }
        let entities = new_names.clone();
        self.make_types(new, version + 1, &mut new_names, &|decl| {
            let mut inside = Vec::new();
            new.entities_in(&decl.name, &mut Vec::new(), &mut inside);
            let same = new.same_type(old, &decl.name, &mut Vec::new()) && inside.iter().all(|n| entities.get(n) == old_names.get(n));
            own(new, decl).or_else(|| same.then(|| old_names[&decl.name].clone()))
        });

        // The program's own `Page<Int>` is found as usual.
        self.names.types.extend(new_names.iter().filter(|(_, ty)| matches!(ty, Ty::Named(_))).map(|(name, ty)| (name.clone(), ty.id())));
        let mut step = Step { entities: Vec::new(), values: HashMap::new() };
        for (place, (decl, plan)) in new.decls.iter().zip(plans).enumerate() {
            let Some(before) = plan.old.map(|i| &old.decls[i]) else { continue };
            let from = old_names[&before.name].clone();
            let mut exprs = HashMap::new();
            {
                let mut set = |c: &mut Self, change: usize, ty: Ty| {
                    let expr = c.check_change(&changes[change], &from, ty);
                    exprs.insert(change, expr);
                };
                let whole = new_names[&decl.name].clone();
                for change in plan.whole.iter().chain(plan.replaced.values()) {
                    set(self, *change, whole.clone());
                }
                let groups = std::iter::once((&decl.fields, &plan.fields)).chain(decl.variants.iter().zip(&plan.variants).map(|((_, f), (_, p))| (f, p)));
                for (parts, sources) in groups {
                    for (part, source) in parts.iter().zip(sources) {
                        if let Origin::Set(change) = source {
                            set(self, *change, read_type(&part.ty, &new_names));
                        }
                    }
                }
            }
            let sources = |c: &mut Self, variant: Option<usize>, parts: &[Part], from: &[Origin]| -> Vec<Source<'a>> {
                let owner = variant.map_or(decl.name.clone(), |v| format!("{}.{}", decl.name, decl.variants[v].0));
                let one = |(field, (part, from)): (usize, (&Part, &Origin))| match from {
                    Origin::Old(i) => Source::Old(*i),
                    Origin::Set(change) => Source::Expr(exprs[change]),
                    Origin::New => c.added(models, drafts, i, (place, variant, field), part, &owner, at),
                };
                parts.iter().zip(from).enumerate().map(one).collect()
            };
            let fields = sources(self, None, &decl.fields, &plan.fields);
            if decl.kind == DeclKind::Entity {
                let named = decl.fields.iter().map(|f| f.name.clone()).zip(fields).collect();
                step.entities.push(EntityStep { ty: from.id().expect("an entity"), to: Some((decl.name.clone(), named)) });
                continue;
            }
            let mut variants = Vec::new();
            for old_variant in 0..if plan.whole.is_some() { 0 } else { before.variants.len() } {
                if let Some(change) = plan.replaced.get(&old_variant) {
                    variants.push(VariantStep::Replace(exprs[change]));
                    continue;
                }
                let to = plan.variants.iter().position(|(old, _)| *old == Some(old_variant)).expect("planned without problems");
                variants.push(VariantStep::Keep(to, sources(self, Some(to), &decl.variants[to].1, &plan.variants[to].1)));
            }
            let whole = plan.whole.map(|change| exprs[&change]);
            let (Some(from), Some(to)) = (from.id(), new_names[&decl.name].id()) else { continue };
            step.values.insert(from, ValueStep { to, whole, fields, variants });
        }
        for (i, decl) in old.decls.iter().enumerate() {
            if decl.kind == DeclKind::Entity && !plans.iter().any(|p| p.old == Some(i)) {
                step.entities.push(EntityStep { ty: old_names[&decl.name].id().expect("an entity"), to: None });
            }
        }
        self.names.types = type_names;
        step
    }

    /// Checks the value of `Invoice.due = ...`, which has the type `wanted`.
    fn check_change(&mut self, change: &'a Change, old: &Ty, wanted: Ty) -> StepExpr<'a> {
        let ChangeKind::Set(value) = &change.kind else { unreachable!("only these have values") };
        let takes_old = matches!(value.kind, ExprKind::Closure { .. });
        let expected = if takes_old {
            Ty::Func { pure: false, sendable: false, params: vec![old.clone()], result: Box::new(wanted), fails: Vec::new() }
        } else {
            wanted
        };
        let node = self.node();
        self.must_be_pure.push((node, change.path[0].span, "an upgrade step".into()));
        self.fresh_body(node, None, Some(Vec::new()), |c| c.check(value, &expected));
        StepExpr { value, takes_old }
    }

    /// The value of a field that an older version did not have, and that its step does not set.
    #[allow(clippy::too_many_arguments)]
    fn added(
        &mut self,
        models: &[Model],
        drafts: &[Draft<'a>],
        step: usize,
        place: (usize, Option<usize>, usize),
        part: &Part,
        owner: &str,
        at: Span,
    ) -> Source<'a> {
        let (new, current) = (&models[step + 1], &models[models.len() - 1]);
        if let Some((decl, variant, field)) = survives(drafts, step + 1, place.0, place.1, place.2)
            && let decl = &current.decls[decl]
            && let now = variant.map_or(&decl.fields, |v| &decl.variants[v].1)
            && now[field].ty == part.ty
            && new.same_type(current, &part.ty, &mut Vec::new())
            && let Some(id) = self.saved_names.get(&decl.name).and_then(Ty::id)
        {
            let has_default = match (&self.types[id].kind, variant) {
                (TypeKindInfo::Entity(info), _) => info.header.get(field).is_none_or(|p| p.has_default),
                (TypeKindInfo::Data(fields), _) => fields[field].has_default,
                (TypeKindInfo::Enum(all), Some(v)) => all[v].1[field].has_default,
                _ => false,
            };
            if has_default {
                return Source::Default(id, variant, field);
            }
        }
        if part.ty.ends_with('?') {
            return Source::Nothing;
        }
        let path = format!("{owner}.{}", part.name);
        let is_last = step + 2 == models.len();
        let message = if is_last {
            format!("`{path}` is new in version {} and has no default", step + 2)
        } else {
            format!("`{path}` is new in version {}, and its default from then is no longer known", step + 2)
        };
        self.error_help(at, message, format!("add `{path} = old => ...` to `upgrade {}`", step + 2));
        Source::Nothing
    }
}

fn read_type(ty: &str, names: &HashMap<String, Ty>) -> Ty {
    let mut reader = TypeReader { rest: ty, names };
    reader.read().filter(|_| reader.rest.is_empty()).unwrap_or(Ty::Unknown)
}

fn params_of(parts: &[Part], names: &HashMap<String, Ty>) -> Vec<ParamInfo> {
    parts.iter().map(|p| ParamInfo { name: p.name.clone(), ty: read_type(&p.ty, names), has_default: false }).collect()
}
