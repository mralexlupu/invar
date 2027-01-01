//! Stores that are kept in files. The runtime opens, reads and writes them, and this tells it what they hold.

use super::entities::START;
use super::*;
use crate::check::{describe_types, saved_types};

impl<'a> Writer<'a> {
    /// `Books.open(path)`
    pub(super) fn open_store(&mut self, id: usize, path: &'a Expr, span: Span) -> Made {
        if self.program.upgrades.get(&id).is_some_and(|u| !u.steps.is_empty()) {
            return refuse(span, "a store with upgrade steps");
        }
        let path = self.expr(path)?;
        if path.ty == Ty::Never {
            return Ok(path);
        }
        let plan = format!("@plan{id}");
        if self.wanted.insert(plan.clone()) {
            self.jobs.push(Job::Plan(id));
        }
        // The store of a new file is made here too, because its message names this place.
        let make = self.fresh("@new");
        self.outer.push(std::mem::take(&mut self.body));
        let store = self.new_entity(id, Vec::new(), span)?;
        self.end_with(&format!("ret ptr {}", store.code));
        self.finish(&format!("ptr {make}()"));
        self.body = self.outer.pop().unwrap_or_default();

        let lost = self.message(span, format!("the last changes to {REASON} are lost: {REASON}"));
        let why = self.place("ptr");
        let store = self.value(format!("call ptr @invar_open_store(ptr {plan}, ptr {}, ptr {make}, ptr {lost}, ptr {why})", path.code));
        self.drop_value(&path);
        let good = self.value(format!("icmp ne ptr {store}, null"));
        let why = self.raise_unless(&good, "IoError", |w| w.value(format!("load ptr, ptr {why}")), span);
        why?;
        Ok(Val::new(Ty::Named(id), store))
    }

    /// `books.saved()`
    pub(super) fn wait_until_saved(&mut self, store: &Val, span: Span) -> Made {
        let problem = self.value(format!("call ptr @invar_wait_until_saved(ptr {})", store.code));
        self.drop_value(store);
        let good = self.value(format!("icmp eq ptr {problem}, null"));
        self.raise_unless(&good, "IoError", |_| problem, span)?;
        Ok(Val::void())
    }

    /// Fails with an error of the language unless the condition is true.
    pub(super) fn raise_unless(&mut self, condition: &str, name: &str, message: impl FnOnce(&mut Self) -> String, span: Span) -> Made<()> {
        let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
        self.split(condition, &fine, &failed);
        self.label_after_jump(&failed);
        let message = message(self);
        let error = self.problem(name, &message, span)?;
        self.raise(&error.code, span)?;
        self.label_after_jump(&fine);
        Ok(())
    }

    /// Writes what the runtime has to know about a store's file.
    pub(super) fn plan(&mut self, id: usize) -> Made<()> {
        let (name, span) = (format!("@plan{id}"), Span::default());
        let types = &self.program.types;
        let Ok(saved) = saved_types(types, id) else { return refuse(span, "this store") };
        let Some(info) = self.entity(&Ty::Named(id)) else { return refuse(span, "this store") };
        let lines = describe_types(types, &saved);
        let texts: Vec<String> = lines.iter().map(|(line, _)| format!("ptr {}", self.text(line))).collect();
        let can_lack: Vec<String> = lines.iter().map(|(_, can)| format!("i8 {}", u8::from(*can))).collect();

        let mut parts = Vec::new();
        for (i, entity) in std::iter::once(id).chain(info.tables.iter().map(|(_, held)| *held)).enumerate() {
            let columns = self.columns(entity)?;
            let count = columns.len();
            let _ = writeln!(self.globals, "{name}.{i} = private constant [{count} x {{ ptr, i64, ptr, ptr, ptr, ptr, i64 }}] [{}]", columns.join(", "));
            let (kind, title) = (self.kind_name(entity, 0), self.text(&types[entity].name));
            let (offset, list) = match i.checked_sub(1) {
                Some(table) => {
                    let offset = self.offset_of(&self.entity_types(&Ty::Named(id)), START.len() + info.fields.len() + table)?;
                    (offset, self.shape_name(&Ty::List(Box::new(Ty::Named(entity)))))
                }
                None => ("0".into(), "null".into()),
            };
            parts.push(format!("{{ ptr, ptr, ptr, i64, i64, ptr }} {{ ptr {kind}, ptr {title}, ptr {name}.{i}, i64 {count}, i64 {offset}, ptr {list} }}"));
        }
        let version = self.program.upgrades.get(&id).map_or(1, |u| u.version);
        let (count, lines) = (parts.len(), texts.len());
        let _ = writeln!(
            self.globals,
            "{name}.parts = private constant [{count} x {{ ptr, ptr, ptr, i64, i64, ptr }}] [{}]\n\
            {name}.lines = private constant [{lines} x ptr] [{}]\n{name}.lack = private constant [{lines} x i8] [{}]\n\
            {name} = private constant {{ i32, ptr, i64, ptr, ptr, i64 }} {{ i32 {version}, ptr {name}.parts, i64 {count}, ptr {name}.lines, ptr {name}.lack, i64 {lines} }}",
            parts.join(", "), texts.join(", "), can_lack.join(", ")
        );
        Ok(())
    }

    /// The columns of an entity's table in the file.
    fn columns(&mut self, id: usize) -> Made<Vec<String>> {
        let (ty, span) = (Ty::Named(id), Span::default());
        let Some(info) = self.entity(&ty) else { return refuse(span, "this store") };
        let (types, kind) = (self.entity_types(&ty), self.kind_name(id, 0));
        let header = self.headers.get(&(id, 0)).copied().unwrap_or(&[]);
        let mut out = Vec::new();
        for (i, field) in info.fields.iter().enumerate() {
            let written = self.known(&field.ty, span)?;
            let write = self.cell_writer(&field.ty)?;
            let read = self.json_name("take", &field.ty, span)?;
            // What an older file lacks gets the value that the field starts with now.
            let value = match i.checked_sub(info.header.len()) {
                Some(body) => Some(self.starting_value(id, body, &field.ty)?),
                None => match header.get(i).and_then(|p| p.default.as_ref()) {
                    Some(default) => Some(self.apart(default, &field.ty)?),
                    None if field.ty.is_optional() => Some(self.none(&field.ty, span)?),
                    None => None,
                },
            };
            let default = match value {
                Some(value) => {
                    self.line(format!("store {written} {}, ptr %out", value.code));
                    self.end_with("ret void");
                    let name = format!("{kind}.start{i}");
                    self.finish(&format!("void {name}(ptr %out)"));
                    name
                }
                None => "null".into(),
            };
            let (title, offset, element) = (self.text(&field.name), self.offset_of(&types, START.len() + i)?, self.type_name(&field.ty));
            out.push(format!(
                "{{ ptr, i64, ptr, ptr, ptr, ptr, i64 }} {{ ptr {title}, i64 {offset}, ptr {element}, ptr {write}, ptr {read}, ptr {default}, i64 {} }}",
                self.cell_form(&field.ty)
            ));
        }
        Ok(out)
    }

    /// How the runtime makes JSON out of a cell for a value of this type.
    fn cell_form(&self, ty: &Ty) -> i64 {
        match self.bare(self.bare(ty).present()) {
            Ty::Bool => 1,
            Ty::Str | Ty::Char | Ty::Decimal | Ty::Date | Ty::Float => 2,
            Ty::Int | Ty::Sized(_) => 3,
            Ty::Named(id) if matches!(self.program.types[id].kind, TypeKindInfo::Enum(_)) => 4,
            _ => 0,
        }
    }

    /// Writes the function that turns a value of this type into a cell. Simple values are easy to read with other programs, and
    /// the rest is JSON.
    fn cell_writer(&mut self, ty: &Ty) -> Made<String> {
        let (name, span) = (format!("@t{}.cell", self.type_number(ty)), Span::default());
        if !self.wanted.insert(name.clone()) {
            return Ok(name);
        }
        let written = self.known(ty, span)?;
        let mut value = Val::new(ty.clone(), self.value(format!("load {written}, ptr %at")));
        if ty.is_optional() {
            // The cell is empty already.
            let (some, none) = (self.fresh("some"), self.fresh("none"));
            let present = self.is_present(&value, span)?;
            self.split(&present, &some, &none);
            self.label_after_jump(&none);
            self.end_with("ret i1 true");
            self.label_after_jump(&some);
            value = self.unwrap(&value, span)?;
        }
        let bare = Val::new(self.bare(&value.ty), value.code.clone());
        let as_text = |w: &mut Self, value: Val| -> Made<()> {
            w.keep(&value);
            let text = w.show(value, false, span)?;
            w.line(format!("call void @invar_cell_text(ptr %out, ptr {})", text.code));
            Ok(())
        };
        match &bare.ty {
            Ty::Bool | Ty::Int | Ty::Id(_) | Ty::Sized(_) => {
                let machine = self.known(&bare.ty, span)?;
                let signed = is_signed(&bare.ty) && bare.ty != Ty::Bool;
                let wide = if machine == "i64" { bare.code.clone() } else { self.value(format!("{} {machine} {} to i64", if signed { "sext" } else { "zext" }, bare.code)) };
                if bare.ty == Ty::Sized("UInt64") {
                    // SQLite has no larger numbers than an `Int`.
                    let (large, small) = (self.fresh("large"), self.fresh("small"));
                    let over = self.value(format!("icmp slt i64 {wide}, 0"));
                    self.split(&over, &large, &small);
                    self.label_after_jump(&large);
                    as_text(self, bare.clone())?;
                    self.end_with("ret i1 true");
                    self.label_after_jump(&small);
                }
                self.line(format!("call void @invar_cell_int(ptr %out, i64 {wide})"));
            }
            Ty::Float => self.line(format!("call void @invar_cell_float(ptr %out, double {})", bare.code)),
            Ty::Str | Ty::Char | Ty::Decimal | Ty::Date => as_text(self, bare.clone())?,
            _ if self.entity(&bare.ty).is_some() => {
                let id = self.field(&bare.code, &START, 0, span)?;
                self.line(format!("call void @invar_cell_int(ptr %out, i64 {})", id.code));
            }
            _ => {
                if let Ty::Named(id) = bare.ty
                    && let TypeKindInfo::Enum(all) = &self.program.types[id].kind
                {
                    let found = self.kind_of(&bare);
                    for i in (0..all.len()).filter(|i| all[*i].1.is_empty()) {
                        let (kind, same, other) = (self.kind_name(id, i), self.fresh("same"), self.fresh("other"));
                        let fits = self.value(format!("icmp eq ptr {found}, {kind}"));
                        self.split(&fits, &same, &other);
                        self.label_after_jump(&same);
                        as_text(self, bare.clone())?;
                        self.end_with("ret i1 true");
                        self.label_after_jump(&other);
                    }
                }
                let (put, at) = (self.json_name("put", &bare.ty, span)?, self.spill(&bare, span)?);
                let out = self.value("call ptr @invar_json_start()");
                let done = self.value(format!("call zeroext i1 {put}(ptr {at}, ptr {out})"));
                let text = self.value(format!("call ptr @invar_json_finish(ptr {out})"));
                self.line(format!("call void @invar_cell_text(ptr %out, ptr {text})"));
                self.end_with(&format!("ret i1 {done}"));
            }
        }
        self.end_with("ret i1 true");
        self.finish(&format!("zeroext i1 {name}(ptr %at, ptr %out)"));
        Ok(name)
    }
}
