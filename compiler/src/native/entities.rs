//! Entities, stores and actions.
//!
//! An entity is an object with a few more things at its start, which only the runtime uses. Its fields follow, and the tables
//! of a store after those.

use super::*;
use crate::check::EntityInfo;

/// What the body of an entity or store declares.
#[derive(Default)]
pub(super) struct Shape<'a> {
    /// The fields of the body: their types and starting values.
    fields: Vec<(&'a Type, Option<&'a Expr>)>,
    rules: Vec<(&'a str, &'a Expr)>,
    /// `many`: the name, the type of the entities and their field.
    many: Vec<(&'a str, Span, &'a str)>,
    exposed: Vec<&'a [Name]>,
}

/// What every entity starts with: its `id`, its state, its store, two neighbours and a number.
pub(super) const START: [Ty; 6] = [Ty::Int, Ty::Int, Ty::Pointer, Ty::Pointer, Ty::Pointer, Ty::Int];

impl<'a> Writer<'a> {
    pub(super) fn note_body(&mut self, name: &Name, members: &'a [Member]) {
        let Some(Global::Type(id)) = self.program.globals.get(&name.span) else { return };
        let mut shape = Shape::default();
        for member in members {
            match &member.kind {
                MemberKind::Field { ty, value, .. } => shape.fields.push((ty, value.as_ref())),
                MemberKind::Rule { text, condition } => shape.rules.push((text, condition)),
                MemberKind::Many { ty, name, by } => shape.many.push((&name.text, ty.span, &by.text)),
                MemberKind::Expose(paths) => shape.exposed.extend(paths.iter().map(Vec::as_slice)),
                _ => {}
            }
        }
        self.bodies.insert(*id, shape);
    }

    pub(super) fn entity(&self, ty: &Ty) -> Option<&'a EntityInfo> {
        match ty {
            Ty::Named(id) if let TypeKindInfo::Entity(info) = &self.program.types[*id].kind => Some(info),
            _ => None,
        }
    }

    /// The types of all that an entity holds, from its `id` on.
    pub(super) fn entity_types(&self, ty: &Ty) -> Vec<Ty> {
        let Some(info) = self.entity(ty) else { return Vec::new() };
        let tables = info.tables.iter().map(|(_, held)| Ty::List(Box::new(Ty::Named(*held))));
        START.into_iter().chain(info.fields.iter().map(|f| f.ty.clone())).chain(tables).collect()
    }

    /// Where a field is among those, and its type.
    pub(super) fn entity_field(&self, ty: &Ty, name: &str) -> Option<(usize, Ty)> {
        let info = self.entity(ty)?;
        let i = info.fields.iter().position(|f| f.name == name)?;
        Some((START.len() + i, info.fields[i].ty.clone()))
    }

    /// Where a table is among those.
    fn table(&self, store: &Ty, name: &str) -> Option<usize> {
        let info = self.entity(store)?;
        Some(START.len() + info.fields.len() + info.tables.iter().position(|(n, _)| n == name)?)
    }

    // ------------------------------------------------------------ Making

    /// Makes an entity out of the values in its header.
    pub(super) fn new_entity(&mut self, id: usize, mut values: Vec<Val>, span: Span) -> Made {
        let ty = Ty::Named(id);
        self.known(&ty, span)?;
        let Some(info) = self.entity(&ty) else { return refuse(span, "this") };
        let held = self.body.held.len();
        for value in &values {
            self.hold(value);
        }
        // These see none of the names here.
        let count = self.bodies.get(&id).map_or(0, |b| b.fields.len());
        for i in 0..count {
            let ty = info.fields[values.len()].ty.clone();
            let value = self.starting_value(id, i, &ty)?;
            self.hold(&value);
            values.push(value);
        }
        for (_, table) in &info.tables {
            let list = self.empty(&Ty::List(Box::new(Ty::Named(*table))), span)?;
            self.hold(&list);
            values.push(list);
        }
        self.body.held.truncate(held);
        if self.body.ended {
            return Ok(Val::never());
        }
        let start = START.map(|ty| {
            let code = if ty == Ty::Pointer { "null" } else { "0" };
            Val::new(ty, code)
        });
        let values: Vec<Val> = start.into_iter().chain(values).collect();
        let kind = self.kind_name(id, 0);
        let object = self.object_of(&kind, &values, span)?;
        let name = &self.program.types[id].name;
        let unadded = self.message(span, format!("this new `{name}` was not added to its table before the action ended"));
        let broken = self.message(span, format!("a new `{name}` breaks its own rule \"{REASON}\""));
        self.line(format!("call void @invar_add_entity(ptr {object}, ptr {unadded}, ptr {broken})"));
        Ok(Val::new(ty, object))
    }

    /// What a field of the body starts with.
    pub(super) fn starting_value(&mut self, id: usize, i: usize, ty: &Ty) -> Made {
        let (written, start) = self.bodies[&id].fields[i];
        match start {
            Some(start) => self.apart(start, ty),
            None => self.default_of(ty, written.span),
        }
    }

    /// Works out a value that sees none of the names here.
    pub(super) fn apart(&mut self, value: &'a Expr, ty: &Ty) -> Made {
        let (locals, types) = (std::mem::take(&mut self.body.locals), std::mem::take(&mut self.body.types));
        let made = self.expr(value);
        self.body.types = types;
        self.body.locals = locals;
        self.convert(made?, ty, value.span)
    }

    /// Writes what the runtime has to know about a type of entity.
    pub(super) fn entity_kind(&mut self, name: &str, id: usize, info: &'a EntityInfo) -> Made<()> {
        let (ty, span) = (Ty::Named(id), Span::default());
        let types = self.entity_types(&ty);
        self.write_counting(name, &types)?;
        self.line("call void @invar_forget_entity(ptr %a)");
        self.line(format!("call void {name}.drop(ptr %a)"));
        self.end_with("ret void");
        self.finish(&format!("void {name}.free(ptr %a)"));

        let mut rules = "null".to_string();
        if info.has_rules {
            rules = format!("{name}.rules");
            self.write_rules(&rules, id, &ty)?;
        }
        let mut fields = Vec::new();
        for (i, field) in info.fields.iter().enumerate() {
            let offset = self.offset_of(&types, START.len() + i)?;
            let kind = self.type_name(&field.ty);
            // A list or set may also be optional, but then it is never `none` if something is in it.
            let link = match field.ty.present() {
                Ty::List(held) if self.entity(held).is_some() => 2,
                Ty::Set(held) if self.entity(held).is_some() => 3,
                link if field.ty.is_optional() && self.entity(link).is_some() => 1,
                _ => 0,
            };
            if field.ty.any(&mut |ty| self.is_trait(ty)) {
                return refuse(span, &format!("`{}`, a field of an entity with a trait in its type,", field.name));
            }
            fields.push(format!("{{ i64, ptr, i64 }} {{ i64 {offset}, ptr {kind}, i64 {link} }}"));
        }
        let (title, count) = (self.text(&self.program.types[id].name), fields.len());
        let _ = writeln!(self.globals, "{name}.fields = private constant [{count} x {{ i64, ptr, i64 }}] [{}]", fields.join(", "));
        let _ = writeln!(
            self.globals,
            "{name}.info = private constant {{ ptr, ptr, i64, i64, ptr, i64 }} {{ ptr {title}, ptr {rules}, i64 {}, i64 {}, ptr {name}.fields, i64 {count} }}",
            i32::from(info.is_store), i32::from(info.in_table)
        );
        let size = self.size_of(&self.object_type(&types, span)?);
        let links = self.links_of(name, &types)?;
        let functions = [&format!("{name}.free"), "null", "@invar_entity_show", "@invar_entity_equal", "@invar_entity_hash"];
        self.declare_kind(name, functions, &size, id as i64, ["null", "null", &format!("{name}.info"), &links.0, &links.1]);
        Ok(())
    }

    /// Writes the function that finds the first rule that an entity breaks.
    fn write_rules(&mut self, name: &str, id: usize, ty: &Ty) -> Made<()> {
        // The entity stays alive without a reference from here.
        let place = self.place("ptr");
        self.line(format!("store ptr %self, ptr {place}"));
        self.body.locals.push(Local { name: "self".into(), ty: ty.clone(), place, shared: None });
        for i in 0..self.bodies.get(&id).map_or(0, |b| b.rules.len()) {
            let (text, condition) = self.bodies[&id].rules[i];
            let (holds, broken) = (self.fresh("holds"), self.fresh("broken"));
            let value = self.expr(condition)?;
            self.split(&value.code, &holds, &broken);
            self.label_after_jump(&broken);
            let text = self.text(text);
            self.end_with(&format!("ret ptr {text}"));
            self.label_after_jump(&holds);
        }
        self.end_with("ret ptr null");
        self.finish(&format!("ptr {name}(ptr %self)"));
        Ok(())
    }

    // ------------------------------------------------------------ Reading

    /// If a rule is being checked, notes that it reads this entity. Code that reads `self` does not do this, because whoever
    /// called it with another entity has.
    pub(super) fn reads(&mut self, entity: &Val) {
        let (note, done) = (self.fresh("note"), self.fresh("done"));
        let reading = self.value("load ptr, ptr @invar_reading");
        let nobody = self.value(format!("icmp eq ptr {reading}, null"));
        self.split(&nobody, &done, &note);
        self.label_after_jump(&note);
        self.line(format!("call void @invar_reads(ptr {})", entity.code));
        self.label(&done);
    }

    /// A field or table of `self`, by its name alone.
    pub(super) fn own_field(&mut self, name: &str, span: Span) -> Made<Option<Val>> {
        let Some((ty, place)) = self.local("self") else { return Ok(None) };
        let (i, types) = match &ty {
            _ if self.entity(&ty).is_some() => {
                let Some(i) = self.entity_field(&ty, name).map(|(i, _)| i).or_else(|| self.table(&ty, name)) else { return Ok(None) };
                (i, self.entity_types(&ty))
            }
            Ty::Named(id) if matches!(self.program.types[*id].kind, TypeKindInfo::Data(_)) => {
                let Some(i) = self.fields(*id, 0).iter().position(|f| f.name == name) else { return Ok(None) };
                (i, self.field_types(*id, 0))
            }
            _ => return Ok(None),
        };
        let this = self.value(format!("load ptr, ptr {place}"));
        let value = self.field(&this, &types, i, span)?;
        self.keep(&value);
        Ok(Some(value))
    }

    /// A part of an entity, which is dropped. Gives `None`, and drops nothing, if that is not a field or anything like one.
    pub(super) fn entity_part(&mut self, entity: &Val, info: &'a EntityInfo, name: &str, span: Span) -> Made<Option<Val>> {
        let Ty::Named(id) = entity.ty else { return Ok(None) };
        let types = self.entity_types(&entity.ty);
        let value = if let Some(i) = self.entity_field(&entity.ty, name).map(|(i, _)| i).or_else(|| self.table(&entity.ty, name)) {
            let value = self.field(&entity.code, &types, i, span)?;
            self.keep(&value);
            value
        } else if name == "id" {
            let number = self.field(&entity.code, &types, 0, span)?;
            Val::new(Ty::Id(id), number.code)
        } else if let Some((_, at, by)) = self.bodies.get(&id).and_then(|b| b.many.iter().find(|(n, ..)| *n == name)).copied() {
            let Some(target) = self.program.notes.get(&at) else { return refuse(span, "this `many`") };
            self.many(entity, target, by, span)?
        } else if let Some(path) = self.bodies.get(&id).and_then(|b| b.exposed.iter().find(|p| p[p.len() - 1].text == name)).copied() {
            self.keep(entity);
            let mut value = entity.clone();
            for step in path {
                value = self.part(value, &step.text, step.span)?;
            }
            value
        } else {
            return if info.views.iter().any(|(n, _)| n == name) { refuse(span, &format!("`{name}`")) } else { Ok(None) };
        };
        self.drop_value(entity);
        Ok(Some(value))
    }

    /// Every entity in the table of its type whose field is this one.
    fn many(&mut self, entity: &Val, target: &Ty, by: &str, span: Span) -> Made {
        let Ty::Named(held) = target else { return refuse(span, "this `many`") };
        let list = Ty::List(Box::new(target.clone()));
        let kind = self.shape_name(&list);
        let found = self.program.types.iter().enumerate().find_map(|(id, _)| {
            let info = self.entity(&Ty::Named(id))?;
            let (name, _) = info.tables.iter().find(|(_, t)| t == held)?;
            Some((id, name))
        });
        let (Some((store, table)), Some((field, _))) = (found, self.entity_field(target, by)) else { return refuse(span, "this `many`") };
        let store_type = Ty::Named(store);
        let Some(table) = self.table(&store_type, table) else { return refuse(span, "this `many`") };
        let table = self.offset_of(&self.entity_types(&store_type), table)?;
        let field = self.offset_of(&self.entity_types(target), field)?;
        let store = self.kind_name(store, 0);
        Ok(Val::new(list, self.value(format!("call ptr @invar_many(ptr {}, ptr {store}, i64 {table}, i64 {field}, ptr {kind})", entity.code))))
    }

    /// Whether code gives an entity, as the object of an assignment.
    pub(super) fn is_entity_expr(&mut self, object: &'a Expr) -> bool {
        let ty = match &object.kind {
            ExprKind::SelfValue => self.local("self").map(|(ty, _)| ty),
            ExprKind::Name(_) => self.value_type(object.span),
            _ => None,
        };
        ty.is_some_and(|ty| self.entity(&ty).is_some())
    }

    // ------------------------------------------------------------ Changing

    /// `customers.add(item)` and `customers.remove(item)`
    pub(super) fn table_call(&mut self, table: &'a Expr, adds: bool, item: &'a Expr, span: Span) -> Made {
        let (store, name) = match &table.kind {
            ExprKind::Name(name) => (self.this(span)?, name),
            ExprKind::Member { object, name, .. } => (self.link(object)?, &name.text),
            _ => return refuse(span, "this table"),
        };
        let Some(i) = self.table(&store.ty, name) else { return refuse(span, "this table") };
        let offset = self.offset_of(&self.entity_types(&store.ty), i)?;
        self.hold(&store);
        let item = self.expr(item)?;
        self.let_go(&store);
        let Ty::Named(id) = item.ty else { return Ok(item) };
        let name = &self.program.types[id].name;
        if adds {
            let elsewhere = self.message(span, format!("this `{name}` is already in another store"));
            let removed = self.message(span, format!("this `{name}` was removed, so it cannot be added again"));
            self.line(format!("call void @invar_table_add(ptr {}, i64 {offset}, ptr {}, ptr {elsewhere}, ptr {removed})", store.code, item.code));
            self.drop_value(&store);
            return Ok(item);
        }
        let problem = self.value(format!("call ptr @invar_table_remove(ptr {}, i64 {offset}, ptr {})", store.code, item.code));
        self.drop_value(&item);
        self.drop_value(&store);
        let (failed, fine) = (self.fresh("failed"), self.fresh("fine"));
        let good = self.value(format!("icmp eq ptr {problem}, null"));
        self.split(&good, &fine, &failed);
        self.label_after_jump(&failed);
        let error = self.problem("StillReferenced", &problem, span)?;
        self.raise(&error.code, span)?;
        self.label_after_jump(&fine);
        Ok(Val::void())
    }

    /// One of the errors of the language, with a message that it takes over.
    pub(super) fn problem(&mut self, name: &str, message: &str, span: Span) -> Made {
        let Some(id) = self.program.type_names.get(name).copied().flatten() else { return refuse(span, &format!("`{name}`")) };
        self.object(id, 0, &[Val::new(Ty::Str, message)], span)
    }

    /// Writes an action. What it does is in a function of its own, so that whichever way that ends, this can check the rules
    /// or undo it.
    pub(super) fn action(&mut self, id: usize, name: &str, when: Option<&'a Expr>, signature: &Signed, types: Known) -> Made<()> {
        let info = &self.program.functions[id];
        let (at, title) = (info.decl.name.span, &info.decl.name.text);
        let Some(owner) = &info.owner else { return refuse(at, "this action") };
        self.body.types = types.clone();
        self.body.result = Some(signature.result.clone());
        self.body.outcome = Outcome::Returned;
        let mut head = vec![self.take_self(owner, at)?];
        for (i, (ty, written)) in signature.params.iter().zip(&info.decl.params).enumerate() {
            head.push(format!("{} %a{i}", self.known(ty, at)?));
            self.bind(&written.name.text, &Val::new(ty.clone(), format!("%a{i}")), written.name.span)?;
        }
        let (gone, there) = (self.fresh("gone"), self.fresh("there"));
        let removed = self.value("call zeroext i1 @invar_was_removed(ptr %self)");
        self.split(&removed, &gone, &there);
        self.label_after_jump(&gone);
        let Ty::Named(owner_id) = owner else { return refuse(at, "this action") };
        let text = self.text(&format!("this `{}` was removed", self.program.types[*owner_id].name));
        let error = self.problem("NotAllowed", &text, at)?;
        self.fail_with(error, at)?;
        self.label_after_jump(&there);
        if let Some(when) = when {
            let (allowed, refused) = (self.fresh("allowed"), self.fresh("refused"));
            let value = self.expr(when)?;
            self.split(&value.code, &allowed, &refused);
            self.label_after_jump(&refused);
            let text = self.text(&format!("`{title}` is not allowed now"));
            let error = self.problem("NotAllowed", &text, at)?;
            self.fail_with(error, at)?;
            self.label_after_jump(&allowed);
        }
        let mut values = vec![self.this(at)?];
        for (written, ty) in info.decl.params.iter().zip(&signature.params) {
            let Some((_, place)) = self.local(&written.name.text) else { return refuse(at, "this action") };
            values.push(self.load(ty.clone(), &place, at)?);
        }
        let inner = format!("{name}.body");
        self.jobs.push(Job::Function(id, inner.clone(), types));
        self.line("call void @invar_begin_action()");
        let list: Vec<String> = values.iter().map(|v| Ok(format!("{} {}", self.known(&v.ty, at)?, v.code))).collect::<Made<_>>()?;
        let written = self.result_type(&signature.result, true, at)?;
        let both = self.value(format!("call {written} {inner}({})", list.join(", ")));
        let nothing = matches!(signature.result, Ty::Void | Ty::Never);
        let error = if nothing { both.clone() } else { self.value(format!("extractvalue {written} {both}, 0")) };
        let (failed, went_well, broken, done) = (self.fresh("failed"), self.fresh("well"), self.fresh("broken"), self.fresh("done"));
        let good = self.value(format!("icmp eq ptr {error}, null"));
        self.split(&good, &went_well, &failed);

        self.label_after_jump(&failed);
        self.line("call void @invar_undo_action()");
        self.fail_with(Val::new(Ty::Errors(Vec::new()), error), at)?;

        self.label_after_jump(&went_well);
        let message = self.place("ptr");
        let problem = self.value(format!("call i32 @invar_end_action(ptr {message})"));
        let good = self.value(format!("icmp eq i32 {problem}, 0"));
        self.split(&good, &done, &broken);

        self.label_after_jump(&broken);
        self.line("call void @invar_undo_action()");
        if !nothing {
            let value = self.value(format!("extractvalue {written} {both}, 1"));
            self.drop_value(&Val::new(signature.result.clone(), value));
        }
        let message = self.value(format!("load ptr, ptr {message}"));
        for (number, name) in [(1, "NotAllowed"), (2, "RuleBroken")] {
            let (same, other) = (self.fresh("same"), self.fresh("other"));
            let fits = self.value(format!("icmp eq i32 {problem}, {number}"));
            self.split(&fits, &same, &other);
            self.label_after_jump(&same);
            let error = self.problem(name, &message, at)?;
            self.fail_with(error, at)?;
            self.label_after_jump(&other);
        }
        self.end_with("unreachable");

        self.label_after_jump(&done);
        self.leave(0)?;
        self.end_with(&format!("ret {written} {both}"));
        self.finish(&format!("{written} {name}({})", head.join(", ")));
        Ok(())
    }
}
