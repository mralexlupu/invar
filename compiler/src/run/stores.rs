//! Opens stores from disk, and passes on what actions change.

use super::upgrades::Rows;
use super::*;
use crate::check::{describe_types, saved_types, show_type};
use crate::json::{self, Json, Links};
use crate::storage::{Batch, Cell, File, Header, Op, Row, Saver, Table};

/// A store that is kept in a file.
pub(super) struct SavedStore<'a> {
    entity: Rc<Entity<'a>>,
    path: String,
    /// Where the program opened it.
    span: Span,
    saver: Saver,
    /// The last problem that the user has seen.
    reported: Option<String>,
}

impl<'a> Machine<'a, '_> {
    /// `Books.open(path)`
    pub(super) fn open_store(&mut self, id: usize, path: &str, span: Span) -> Eval<'a> {
        let program: &'a Program<'a> = self.program;
        let io = |m: &Self, problem: String| m.open_problem(path, &problem);
        let TypeKindInfo::Entity(info) = &program.types[id].kind else { return unsupported(span, "this store") };
        let saved = saved_types(&program.types, id).map_err(|p| io(self, p))?;
        let shape = describe_types(&program.types, &saved);
        let lines: Vec<String> = shape.iter().map(|(line, _)| line.clone()).collect();
        // The type behind each table of the file. The first is the store itself.
        let types: Vec<Ty> = std::iter::once(Ty::Named(id)).chain(info.tables.iter().map(|(_, held)| held.clone())).collect();
        let tables: Vec<Table> = types.iter().map(|ty| table_of(program, ty)).collect();

        let upgrades = program.upgrades.get(&id);
        let version = upgrades.map_or(1, |u| u.version);
        let mut file = File::open(path).map_err(|p| io(self, p))?;
        let Some(header) = file.header().map_err(|p| io(self, p))? else {
            let created = self.create(id, Vec::new(), span)?;
            let Value::Entity(store) = &created else { return unsupported(span, "this store") };
            let row = self.row(store).map_err(|p| io(self, p))?;
            let batch = Batch { ops: vec![Op::Put(0, store.id, row)], next_id: self.next_id.load(Ordering::Relaxed) };
            let header = Header { store: program.types[id].name.clone(), version, shape: lines, next_id: self.next_id.load(Ordering::Relaxed) };
            file.rewrite(&header, &[], &tables, &batch).map_err(|p| io(self, p))?;
            self.keep(store.clone(), path, span, file.start(tables));
            return Ok(created);
        };
        if header.store != program.types[id].name {
            return Err(io(self, format!("it holds a `{}`, not a `{}`", header.store, program.types[id].name)));
        }
        if header.version > version {
            let name = &header.store;
            return Err(io(self, format!("it was saved by version {} of `{name}`, and this program has version {version}", header.version)));
        }
        let is_older = header.version < version;
        let mut rows: Vec<Vec<Row>> = Vec::new();
        if let Some(upgrades) = upgrades.filter(|_| is_older) {
            let mut upgraded: Rows = self.upgrade(upgrades, &header, &file, path, span)?;
            rows.extend(tables.iter().map(|t| upgraded.remove(&t.name).unwrap_or_default()));
        } else {
            for table in &tables {
                rows.push(file.rows(table).map_err(|p| io(self, p))?);
            }
        }
        if !is_older && header.shape != lines {
            let empty: Vec<&str> = tables.iter().zip(&rows).filter(|(_, rows)| rows.is_empty()).map(|(t, _)| t.name.as_str()).collect();
            compare(&header.shape, &shape, &empty).map_err(|p| io(self, p))?;
        }
        if rows[0].len() != 1 {
            return Err(io(self, "it is damaged".into()));
        }

        // Links can lead anywhere, so every entity exists before any gets its fields.
        let mut links = Links::new();
        let mut all: Vec<Vec<Rc<Entity<'a>>>> = Vec::new();
        for (place, (ty, rows)) in types.iter().zip(&rows).enumerate() {
            let Some(ty) = ty.id() else { continue };
            let mut entities = Vec::with_capacity(rows.len());
            for (entity_id, _) in rows {
                let entity = Rc::new(Entity {
                    ty,
                    id: *entity_id,
                    fields: Parts::default().into(),
                    tables: vec![Arc::default(); if ty == id { info.tables.len() } else { 0 }].into(),
                    stored: true.into(),
                    removed: false.into(),
                    owner: 0.into(),
                    place: place.into(),
                    version: 0.into(),
                    lazy: Default::default(),
                    waits: false.into(),
                });
                links.insert((ty, *entity_id), entity.clone());
                entities.push(entity);
            }
            all.push(entities);
        }
        let store = all[0][0].clone();
        for ((entities, rows), ty) in all.iter().zip(rows).zip(&types) {
            for (entity, (_, cells)) in entities.iter().zip(rows) {
                let fields = self.read_row(entity, ty, cells, &links, span)?.map_err(|p| io(self, format!("it is damaged: {p}")))?;
                *entity.fields.borrow_mut() = Parts::from(fields);
                entity.owner.set(key(&store));
            }
        }
        *store.tables.borrow_mut() =
            all[1..].iter().map(|entities| parts(entities.iter().cloned().map(Value::Entity).collect())).collect();
        self.next_id.fetch_max(header.next_id, Ordering::Relaxed);
        self.stores.retain(|s| s.strong_count() > 0);
        self.stores.push(Rc::downgrade(&store));
        self.version += 1;
        all.iter().flatten().for_each(|entity| self.entities.push(entity));

        // The rules may be newer than the file, or something else may have changed it.
        let mut wide = Vec::new();
        for entity in all.iter().flatten() {
            let fields = Value::Tuple(Arc::new(entity.fields.borrow().clone()));
            if let Some(problem) = self.broken_inside(&fields)? {
                let problem = format!("`{}` {}: {problem}", program.types[entity.ty].name, entity.id);
                return Err(io(self, problem));
            }
            let (broken, reads_others) = self.broken_rule(entity)?;
            if let Some(rule) = broken {
                let problem = format!("`{}` {} breaks the rule \"{rule}\"", program.types[entity.ty].name, entity.id);
                return Err(io(self, problem));
            }
            if reads_others {
                wide.push(Rc::downgrade(entity));
            }
        }
        if is_older || header.shape != lines {
            let mut ops = Vec::new();
            for (table, entities) in all.iter().enumerate() {
                for entity in entities {
                    ops.push(Op::Put(table, entity.id, self.row(entity).map_err(|p| io(self, p))?));
                }
            }
            let old: Vec<String> = header.shape.iter().filter_map(|l| l.strip_prefix("entity ").map(String::from)).collect();
            let header = Header { shape: lines, version, ..header };
            let batch = Batch { ops, next_id: self.next_id.load(Ordering::Relaxed) };
            file.rewrite(&header, &old, &tables, &batch).map_err(|p| io(self, p))?;
        }
        self.wide.append(&mut wide);
        self.keep(store.clone(), path, span, file.start(tables));
        Ok(Value::Entity(store))
    }

    pub(super) fn open_problem(&self, path: &str, problem: &str) -> Stop<'a> {
        match self.failure::<()>("IoError", format!("cannot open {path}: {problem}")) {
            Err(stop) => stop,
            Ok(()) => unreachable!("a failure is an error"),
        }
    }

    fn keep(&mut self, entity: Rc<Entity<'a>>, path: &str, span: Span, saver: Saver) {
        self.saved.push(SavedStore { entity, path: path.into(), span, saver, reported: None });
    }

    pub(super) fn read_row(&mut self, entity: &Entity<'a>, ty: &Ty, cells: Vec<Option<Cell>>, links: &Links<'a>, span: Span) -> Eval<'a, Result<Vec<Value<'a>>, String>> {
        let program: &'a Program<'a> = self.program;
        let info = &program.types[entity.ty];
        let TypeKindInfo::Entity(details) = &info.kind else { return Ok(Ok(Vec::new())) };
        let mut fields = Vec::with_capacity(cells.len());
        for (i, (field, cell)) in info.entity_fields(ty.args()).iter().zip(cells).enumerate() {
            fields.push(match cell {
                Some(cell) => {
                    let json = from_cell(program, cell, &field.ty);
                    let value = match json {
                        Ok(json) => self.read_json(&json, &field.ty, Some(links))?,
                        Err(problem) => Err(problem),
                    };
                    match value {
                        Ok(value) => value,
                        Err(problem) => return Ok(Err(format!("`{}` {}, `{}`: {problem}", info.name, entity.id, field.name))),
                    }
                }
                None if info.version.is_some() => return Ok(Err(format!("`{}` {} has no `{}`", info.name, entity.id, field.name))),
                // `compare` has made sure that this one can be left out.
                None if details.header.get(i).is_none_or(|p| p.has_default) => self.field_default(entity.ty, i)?,
                None if field.ty.is_optional() => Value::None,
                None => return crash(span, "a value is missing; this is a bug in Invar"),
            });
        }
        Ok(Ok(fields))
    }

    /// The value that a field of an entity starts with.
    pub(super) fn field_default(&mut self, ty: usize, i: usize) -> Eval<'a> {
        let TypeKindInfo::Entity(info) = &self.program.types[ty].kind else { return self.header_default(ty, None, i) };
        match i.checked_sub(info.header.len()) {
            Some(i) => self.starting_value(ty, i),
            None => self.header_default(ty, None, i),
        }
    }

    /// The outer result is for code that runs on the way: a default value is Invar code.
    pub fn read_json(&mut self, json: &Json, ty: &Ty, links: Option<&Links<'a>>) -> Eval<'a, Result<Value<'a>, String>> {
        let program: &'a Program<'a> = self.program;
        let mut stopped: Option<Stop<'a>> = None;
        let result = json::build(program, json, ty, links, &mut |id, variant, field| {
            self.header_default(id, variant, field).map_err(|stop| stopped = Some(stop)).ok()
        });
        if let Some(stop) = stopped {
            return Err(stop);
        }
        match result {
            Ok(value) => {
                let value = self.tidy(value, Span::default())?;
                // `open` looks at the rules itself, after the upgrade steps.
                let broken = if links.is_none() { self.broken_inside(&value)? } else { None };
                Ok(broken.map_or(Ok(value), Err))
            }
            Err(problem) => Ok(Err(problem)),
        }
    }

    fn row(&self, entity: &Entity<'a>) -> Result<Vec<Cell>, String> {
        let info = &self.program.types[entity.ty];
        let TypeKindInfo::Entity(details) = &info.kind else { return Ok(Vec::new()) };
        let fields = entity.fields.borrow();
        let cell = |(i, value): (usize, &Value<'a>)| {
            let explain = |problem: String| format!("`{}.{}` cannot be saved: {problem} has no place in a file", info.name, details.fields[i].name);
            to_cell(self.program, value).map_err(explain)
        };
        fields.iter().enumerate().map(cell).collect()
    }

    /// What the finished action changed in each saved store.
    pub(super) fn batches(&self) -> Result<Vec<(usize, Batch)>, String> {
        let mut out = Vec::new();
        for (i, store) in self.saved.iter().enumerate() {
            let mut seen = HashSet::new();
            let mut ops = Vec::new();
            // Rows are made in the order in which the table got them.
            let added = self.log.iter().filter_map(|c| if let Change::Added(_, _, item) = c { Some(item) } else { None });
            let others = self.log.iter().map(|c| match c {
                Change::Field(entity, ..) | Change::Created(entity, _) | Change::Added(_, _, entity) | Change::Removed(.., entity) => entity,
            });
            for entity in added.chain(others) {
                if entity.owner.get() != key(&store.entity) || !seen.insert(key(entity)) {
                    continue;
                }
                let table = entity.place.get();
                ops.push(if entity.removed.get() { Op::Delete(table, entity.id) } else { Op::Put(table, entity.id, self.row(entity)?) });
            }
            if !ops.is_empty() {
                out.push((i, Batch { ops, next_id: self.next_id.load(Ordering::Relaxed) }));
            }
        }
        Ok(out)
    }

    pub(super) fn send(&mut self, batches: Vec<(usize, Batch)>) {
        for (store, batch) in batches {
            self.saved[store].saver.send(batch);
        }
    }

    /// `books.saved()`
    pub(super) fn wait_until_saved(&mut self, store: &Rc<Entity<'a>>) -> Eval<'a> {
        // A store in memory has nothing to wait for.
        let Some(store) = self.saved.iter().find(|s| Rc::ptr_eq(&s.entity, store)) else { return Ok(Value::Void) };
        let (waiter, path) = (store.saver.waiter(), store.path.clone());
        match self.blocking(waiter) {
            Ok(()) => Ok(Value::Void),
            Err(problem) => self.failure("IoError", format!("cannot save {path}: {problem}")),
        }
    }

    /// A problem with saving that the user has not seen yet.
    pub(super) fn save_problem(&mut self) -> Option<String> {
        self.saved.iter_mut().find_map(|store| {
            let problem = store.saver.problem();
            let is_new = problem != store.reported;
            store.reported.clone_from(&problem);
            let text = |p| format!("cannot save {}: {p}. Invar keeps trying.", store.path);
            problem.filter(|_| is_new).map(text)
        })
    }

    /// Saves what is left when the program ends. `problem` is why it ended early, if it did.
    pub fn finish(&mut self, mut problem: Option<Diag>) -> Option<Diag> {
        problem = self.finish_afters(problem);
        for mut store in std::mem::take(&mut self.saved) {
            let Err(lost) = store.saver.close() else { continue };
            let message = format!("the last changes to {} are lost: {lost}", store.path);
            problem = Some(match problem {
                None => Diag::new(store.span, message),
                Some(first) => {
                    let help = first.help.as_ref().map_or(message.clone(), |help| format!("{help}; {message}"));
                    first.help(help)
                }
            });
        }
        problem
    }
}

pub(super) fn table_of(program: &Program, ty: &Ty) -> Table {
    let columns = ty.id().map_or(Vec::new(), |id| program.types[id].entity_fields(ty.args()).into_iter().map(|f| f.name).collect());
    Table { name: show_type(&program.types, ty), columns }
}

/// Checks that nothing in a file saved with the types `old` is lost or missing with the types `new`.
/// `empty` lists the entity types of which the file has none.
fn compare(old: &[String], new: &[(String, bool)], empty: &[&str]) -> Result<(), String> {
    let split = |line: &str| line.split_once(": ").map_or((line.to_string(), String::new()), |(a, b)| (a.to_string(), b.to_string()));
    let is_empty = |part: &str| {
        let part = part.strip_prefix("entity ").unwrap_or(part);
        empty.contains(&part.split('.').next().unwrap_or(part))
    };
    // Without the kind of type in front. A name can have spaces itself, as in `Pair<Int, String>`.
    let plain = |part: &str| ["entity ", "data ", "enum ", "distinct "].iter().find_map(|kind| part.strip_prefix(kind)).unwrap_or(part).to_string();
    for line in old {
        let (part, was) = split(line);
        if is_empty(&part) || new.iter().any(|(l, _)| l == line) {
            continue;
        }
        return Err(match new.iter().map(|(l, _)| split(l)).find(|(p, _)| *p == part) {
            Some((_, is)) => format!("`{}` was `{was}` when it was saved, and is `{is}` now", plain(&part)),
            None => format!("it has `{}`, which this program does not have", plain(&part)),
        });
    }
    for (line, can_be_missing) in new {
        let (part, _) = split(line);
        if *can_be_missing || is_empty(&part) || old.contains(line) {
            continue;
        }
        let Some((owner, _)) = part.rsplit_once('.') else { continue };
        if old.iter().any(|l| l == owner || l.split_once(' ').is_some_and(|(_, name)| name == owner)) {
            return Err(format!("it was saved without `{part}`, which has no default"));
        }
    }
    Ok(())
}

/// Simple values are easy to read with other programs. The rest is JSON.
pub(super) fn to_cell(program: &Program, value: &Value) -> Result<Cell, String> {
    Ok(match value {
        Value::None => Cell::Null,
        Value::Bool(b) => Cell::Integer((*b).into()),
        Value::Int(n) => Cell::Integer(*n),
        Value::Sized(_, n) => i64::try_from(*n).map_or_else(|_| Cell::Text(n.to_string()), Cell::Integer),
        Value::Float(n) if n.is_finite() => Cell::Real(*n),
        Value::Float(n) => Cell::Text(n.to_string()),
        Value::Entity(entity) => Cell::Integer(entity.id as i64),
        Value::Id(_, id) => Cell::Integer(*id as i64),
        Value::Distinct(_, inner) => to_cell(program, inner)?,
        Value::Str(_) | Value::Char(_) | Value::Decimal(_) | Value::Date(_) | Value::Instant(_) => Cell::Text(show(program, value, false)),
        Value::Duration(micros) => Cell::Text(crate::time::write_duration(*micros)),
        Value::Enum(_, _, fields) if fields.is_empty() => Cell::Text(show(program, value, false)),
        _ => Cell::Text(json::encode_stored(program, value)?),
    })
}

fn from_cell(program: &Program, cell: Cell, ty: &Ty) -> Result<Json, String> {
    let mut base = ty.present();
    while let Ty::Named(id) = base
        && let TypeKindInfo::Distinct(inner) = &program.types[*id].kind
    {
        base = inner.present();
    }
    let is_enum = base.id().is_some_and(|id| matches!(program.types[id].kind, TypeKindInfo::Enum(_)));
    Ok(match cell {
        Cell::Null => Json::Null,
        Cell::Integer(n) if *base == Ty::Bool => Json::Bool(n != 0),
        Cell::Integer(n) => Json::Number(n.to_string()),
        Cell::Real(n) => Json::Number(format!("{n:?}")),
        Cell::Text(text) => match base {
            Ty::Str | Ty::Char | Ty::Decimal | Ty::Date | Ty::Duration | Ty::Instant | Ty::Float => Json::Text(text),
            Ty::Int | Ty::Sized(_) => Json::Number(text),
            _ if is_enum && !text.starts_with('{') => Json::Text(text),
            _ => json::parse_stored(&text)?,
        },
        Cell::Blob(_) => return Err("these bytes are not a value".into()),
    })
}
