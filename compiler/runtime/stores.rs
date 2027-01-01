//! Stores that compiled programs keep in files.
//!
//! The file is written and read by the same code as in the interpreter. This puts entities into its rows and back.

use super::collections::{List, Type, invar_list_push, invar_make_list};
use super::entities::{Changed, Entity, broken_rule, changes, next_id, note_wide, plant, set_opening, take_next_id};
use super::json_text::{Json, parse_stored, quote};
use super::shapes::compare;
use super::storage::{Batch, Cell, File, Header, Op, Row, Saver, Table};
use super::{Kind, Text, invar_drop, invar_drop_object, invar_keep, make, read};
use std::cell::UnsafeCell;
use std::collections::{HashMap, HashSet};
use std::ptr::null_mut;

/// What compiled code says about a store that is opened.
#[repr(C)]
pub struct Plan {
    version: u32,
    /// The store itself, and then its tables.
    tables: *const Part,
    table_count: usize,
    /// The types in the file, and whether an old file may lack each line.
    lines: *const *const Text,
    can_lack: *const u8,
    line_count: usize,
}

#[repr(C)]
struct Part {
    kind: &'static Kind,
    name: *const Text,
    columns: *const Column,
    count: usize,
    /// For a table: where it is in the store, and the kind of the list.
    offset: usize,
    list: *const Kind,
}

#[repr(C)]
struct Column {
    name: *const Text,
    offset: usize,
    ty: &'static Type,
    /// Turns the value at an address into a cell. Says whether that worked.
    write: unsafe extern "C" fn(*const u8, &mut Cell) -> bool,
    read: unsafe extern "C" fn(&Json, *mut u8) -> *mut Text,
    /// Puts the value there that an older file lacks. `None` if it has to have one.
    default: Option<unsafe extern "C" fn(*mut u8)>,
    /// How a cell becomes JSON: one of the constants below.
    form: i64,
}

const BOOL: i64 = 1;
const TEXT: i64 = 2;
const WHOLE: i64 = 3;
const ENUM: i64 = 4;

impl Plan {
    fn parts(&self) -> &'static [Part] {
        unsafe { std::slice::from_raw_parts(self.tables, self.table_count) }
    }
}
impl Part {
    fn columns(&self) -> &'static [Column] {
        unsafe { std::slice::from_raw_parts(self.columns, self.count) }
    }
    fn name(&self) -> &'static str {
        unsafe { read(self.name) }
    }
}

struct Saved {
    store: *mut Entity,
    plan: &'static Plan,
    path: String,
    /// The message for when its last changes are lost, with `\u{1}` where the path and the reason go.
    lost: String,
    saver: Saver,
    /// The last problem that the user has seen.
    reported: Option<String>,
}

#[derive(Default)]
struct State {
    saved: Vec<Saved>,
    /// While a file is read: the entities that links lead to, by type and `id`.
    links: HashMap<(i64, u64), *mut Entity>,
    /// How deep the value is that is being written.
    depth: usize,
}

// Each thread has its own.
thread_local! {
    static STATE: UnsafeCell<Option<Box<State>>> = const { UnsafeCell::new(None) };
}

#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    STATE.with(|s| unsafe { (*s.get()).get_or_insert_with(Box::default) })
}

// ---------------------------------------------------------------- Opening

/// `make_store` makes the store of a new file. If this fails, the result is null and `why` gets the reason.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_open_store(plan: &'static Plan, path: *const Text, make_store: unsafe extern "C" fn() -> *mut Entity, lost: *const Text, why: *mut *mut Text) -> *mut Entity {
    let (path, lost) = unsafe { (read(path), read(lost)) };
    match open(plan, path, make_store) {
        Ok((store, saver)) => {
            // The file stays open until the program ends.
            unsafe { invar_keep(store.cast()) };
            state().saved.push(Saved { store, plan, path: path.into(), lost: lost.into(), saver, reported: None });
            store
        }
        Err(problem) => {
            unsafe { *why = make(&["cannot open ", path, ": ", &problem]) };
            null_mut()
        }
    }
}

fn open(plan: &'static Plan, path: &str, make_store: unsafe extern "C" fn() -> *mut Entity) -> Result<(*mut Entity, Saver), String> {
    let parts = plan.parts();
    let lines = unsafe { std::slice::from_raw_parts(plan.lines, plan.line_count) };
    let can_lack = unsafe { std::slice::from_raw_parts(plan.can_lack, plan.line_count) };
    let shape: Vec<(String, bool)> = lines.iter().zip(can_lack).map(|(line, can)| (unsafe { read(*line) }.to_string(), *can != 0)).collect();
    let lines: Vec<String> = shape.iter().map(|(line, _)| line.clone()).collect();
    let table = |part: &Part| Table { name: part.name().into(), columns: part.columns().iter().map(|c| unsafe { read(c.name) }.to_string()).collect() };
    let tables: Vec<Table> = parts.iter().map(table).collect();

    let mut file = File::open(path)?;
    let Some(header) = file.header()? else {
        let store = unsafe { make_store() };
        let written = unsafe { row(store, &parts[0]) }.and_then(|cells| {
            let id = next_id();
            let batch = Batch { ops: vec![Op::Put(0, unsafe { (*store).id() }, cells)], next_id: id };
            let header = Header { store: parts[0].name().into(), version: plan.version, shape: lines, next_id: id };
            file.rewrite(&header, &[], &tables, &batch)
        });
        if let Err(problem) = written {
            unsafe { invar_drop_object(store.cast()) };
            return Err(problem);
        }
        return Ok((store, file.start(tables)));
    };
    if header.store != parts[0].name() {
        return Err(format!("it holds a `{}`, not a `{}`", header.store, parts[0].name()));
    }
    if header.version > plan.version {
        let name = &header.store;
        return Err(format!("it was saved by version {} of `{name}`, and this program has version {}", header.version, plan.version));
    }
    let rows = tables.iter().map(|t| file.rows(t)).collect::<Result<Vec<_>, _>>()?;
    if header.shape != lines {
        let empty: Vec<&str> = tables.iter().zip(&rows).filter(|(_, rows)| rows.is_empty()).map(|(t, _)| t.name.as_str()).collect();
        compare(&header.shape, &shape, &empty)?;
    }
    if rows[0].len() != 1 {
        return Err("it is damaged".into());
    }

    set_opening(true);
    let all = unsafe { fill(parts, rows) };
    state().links.clear();
    let result = all.and_then(|all| {
        let checked = unsafe { check(parts, &all, header.next_id) };
        let store = all[0][0];
        let written = checked.and_then(|()| {
            if header.shape == lines {
                return Ok(());
            }
            let mut ops = Vec::new();
            for (table, (part, entities)) in parts.iter().zip(&all).enumerate() {
                for entity in entities {
                    ops.push(Op::Put(table, unsafe { (**entity).id() }, unsafe { row(*entity, part) }?));
                }
            }
            let old: Vec<String> = header.shape.iter().filter_map(|l| l.strip_prefix("entity ").map(String::from)).collect();
            let batch = Batch { ops, next_id: next_id() };
            file.rewrite(&Header { shape: lines, version: plan.version, ..header }, &old, &tables, &batch)
        });
        if let Err(problem) = written {
            unsafe { give_up(&all, true) };
            return Err(problem);
        }
        Ok(store)
    });
    set_opening(false);
    Ok((result?, file.start(tables)))
}

/// Makes the entities of a file. Links can lead anywhere, so every entity exists before any gets its fields.
unsafe fn fill(parts: &'static [Part], rows: Vec<Vec<Row>>) -> Result<Vec<Vec<*mut Entity>>, String> {
    let mut all: Vec<Vec<*mut Entity>> = Vec::new();
    for (part, rows) in parts.iter().zip(&rows) {
        let entities = rows.iter().map(|(id, _)| unsafe {
            let entity = plant(part.kind, *id);
            state().links.insert((part.kind.id, *id), entity);
            entity
        });
        all.push(entities.collect());
    }
    for ((part, entities), rows) in parts.iter().zip(&all).zip(rows) {
        for (entity, (id, cells)) in entities.iter().zip(rows) {
            for (column, cell) in part.columns().iter().zip(cells) {
                let place = unsafe { entity.cast::<u8>().add(column.offset) };
                let problem = match (cell, column.default) {
                    (Some(cell), _) => unsafe { from_cell(cell, column, place) },
                    (None, Some(default)) => {
                        unsafe { default(place) };
                        None
                    }
                    // `compare` has made sure that this does not happen.
                    (None, None) => Some("it is missing".into()),
                };
                if let Some(problem) = problem {
                    let text = format!("it is damaged: `{}` {id}, `{}`: {problem}", part.name(), unsafe { read(column.name) });
                    unsafe { give_up(&all, false) };
                    return Err(text);
                }
            }
        }
    }
    let store = all[0][0];
    for (part, entities) in parts.iter().zip(&all) {
        for entity in entities {
            unsafe { (**entity).set_owner(store) };
        }
        if !part.list.is_null() {
            unsafe {
                let list = invar_make_list(&*part.list, entities.len());
                // The table takes over the references.
                entities.iter().for_each(|entity| invar_list_push(list, (&raw const *entity).cast()));
                *store.cast::<u8>().add(part.offset).cast::<*mut List>() = list;
            }
        }
    }
    Ok(all)
}

/// The rules may be newer than the file, or something else may have changed it.
unsafe fn check(parts: &[Part], all: &[Vec<*mut Entity>], next: u64) -> Result<(), String> {
    take_next_id(next);
    let mut wide = Vec::new();
    for (part, entities) in parts.iter().zip(all) {
        for entity in entities {
            let (broken, reads_others) = unsafe { broken_rule(*entity) };
            if !broken.is_null() {
                return Err(format!("`{}` {} breaks the rule \"{}\"", part.name(), unsafe { (**entity).id() }, unsafe { read(broken) }));
            }
            if reads_others {
                wide.push(*entity);
            }
        }
    }
    wide.into_iter().for_each(note_wide);
    Ok(())
}

/// Frees the entities of a file that cannot be used. They may refer to each other in circles.
unsafe fn give_up(all: &[Vec<*mut Entity>], in_tables: bool) {
    unsafe {
        let entities = || all.iter().flatten().copied();
        entities().for_each(|e| invar_keep(e.cast()));
        for entity in entities() {
            let kind = (*entity).kind();
            if let Some(empty) = kind.drop_contents {
                empty(entity.cast());
                entity.cast::<u8>().add(kind.start).write_bytes(0, kind.size - kind.start);
            }
        }
        for (i, entity) in all.iter().enumerate().flat_map(|(i, t)| t.iter().map(move |e| (i, *e))) {
            invar_drop_object(entity.cast());
            // Those in tables lost one more reference with the table.
            if i == 0 || !in_tables {
                invar_drop_object(entity.cast());
            }
        }
    }
}

// ---------------------------------------------------------------- Cells

/// Simple values are easy to read with other programs. The rest is JSON.
unsafe fn from_cell(cell: Cell, column: &Column, place: *mut u8) -> Option<String> {
    let json = match cell {
        Cell::Null => Json::Null,
        Cell::Integer(n) if column.form == BOOL => Json::Bool(n != 0),
        Cell::Integer(n) => Json::Number(n.to_string()),
        Cell::Real(n) => Json::Number(format!("{n:?}")),
        Cell::Text(text) => match column.form {
            TEXT => Json::Text(text),
            WHOLE => Json::Number(text),
            ENUM if !text.starts_with('{') => Json::Text(text),
            _ => match parse_stored(&text) {
                Ok(json) => json,
                Err(problem) => return Some(problem),
            },
        },
        Cell::Blob(_) => return Some("these bytes are not a value".into()),
    };
    unsafe {
        let problem = (column.read)(&json, place);
        if problem.is_null() {
            return None;
        }
        let text = read(problem).to_string();
        invar_drop(problem);
        Some(text)
    }
}

unsafe fn row(entity: *const Entity, part: &Part) -> Result<Vec<Cell>, String> {
    let cell = |column: &Column| {
        state().depth = 0;
        let mut cell = Cell::Null;
        if unsafe { (column.write)(entity.cast::<u8>().add(column.offset), &mut cell) } {
            return Ok(cell);
        }
        let name = unsafe { read(column.name) };
        Err(format!("`{}.{name}` cannot be saved: a value with this many levels has no place in a file", part.name()))
    };
    part.columns().iter().map(cell).collect()
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_cell_int(out: &mut Cell, n: i64) {
    *out = Cell::Integer(n);
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_cell_float(out: &mut Cell, n: f64) {
    *out = if n.is_finite() { Cell::Real(n) } else { Cell::Text(n.to_string()) };
}
/// Takes the text over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_cell_text(out: &mut Cell, text: *mut Text) {
    unsafe {
        *out = Cell::Text(read(text).into());
        invar_drop(text);
    }
}

// ---------------------------------------------------------------- JSON in cells

const MAX_DEPTH: usize = super::json_text::MAX_STORED_DEPTH;

/// Whether a value is not too deep inside another one to be written.
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_enter() -> bool {
    state().depth += 1;
    state().depth <= MAX_DEPTH + 1
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_leave() {
    state().depth -= 1;
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_json_any_float(out: &mut String, n: f64) {
    out.push_str(&if n.is_finite() { format!("{n:?}") } else { quote(&n.to_string()) });
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_any_float(json: &Json, out: *mut f64) -> *mut Text {
    let Json::Text(text) = json else { return unsafe { super::json::invar_json_read_float(json, out) } };
    match text.parse() {
        Ok(n) => {
            unsafe { *out = n };
            null_mut()
        }
        Err(_) => make(&["`", text, "` is not a number"]),
    }
}
/// A link to an entity of the type with the number `id` and the name `title`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_link(json: &Json, id: i64, title: *const Text, out: *mut *mut Entity) -> *mut Text {
    let title = unsafe { read(title) };
    let Json::Number(text) = json else { return make(&["`", title, "` cannot be read from JSON"]) };
    match text.parse().ok().and_then(|n: u64| state().links.get(&(id, n))) {
        Some(entity) => {
            unsafe {
                invar_keep(entity.cast());
                *out = *entity;
            }
            null_mut()
        }
        None => make(&["there is no `", title, "` with `id` ", text]),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_json_read_id(json: &Json, out: *mut i64) -> *mut Text {
    match json {
        Json::Number(text) => match text.parse::<u64>() {
            Ok(n) => {
                unsafe { *out = n as i64 };
                null_mut()
            }
            Err(_) => make(&["this `id` is not valid"]),
        },
        _ => make(&["this type cannot be read from JSON"]),
    }
}

// ---------------------------------------------------------------- Saving

/// Sends what the finished action changed in each store to its file. Changes nothing if something cannot be saved.
pub(super) fn save_changes() -> Result<(), String> {
    if state().saved.is_empty() {
        return Ok(());
    }
    let changed = changes();
    let mut batches = Vec::new();
    for (i, saved) in state().saved.iter().enumerate() {
        let (mut seen, mut ops) = (HashSet::new(), Vec::new());
        for Changed { entity, was_removed } in &changed {
            if !std::ptr::eq(unsafe { (**entity).owner() }, saved.store) || !seen.insert(*entity) {
                continue;
            }
            let (parts, kind, id) = (saved.plan.parts(), unsafe { (**entity).kind() }, unsafe { (**entity).id() });
            let Some(table) = parts.iter().position(|p| std::ptr::eq(p.kind, kind)) else { continue };
            ops.push(if *was_removed { Op::Delete(table, id) } else { Op::Put(table, id, unsafe { row(*entity, &parts[table]) }?) });
        }
        if !ops.is_empty() {
            batches.push((i, Batch { ops, next_id: next_id() }));
        }
    }
    for (i, batch) in batches {
        state().saved[i].saver.send(batch);
    }
    Ok(())
}

/// `books.saved()`. The result is null, or why saving does not work. A store in memory has nothing to wait for.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_wait_until_saved(store: *const Entity) -> *mut Text {
    let Some(saved) = state().saved.iter().find(|s| std::ptr::eq(s.store, store)) else { return null_mut() };
    match super::tasks::blocking(saved.saver.waiter()) {
        Ok(()) => null_mut(),
        Err(problem) => make(&["cannot save ", &saved.path, ": ", &problem]),
    }
}

/// A problem with saving that the user has not seen yet.
#[allow(dead_code)]
pub(super) fn save_problem() -> Option<String> {
    state().saved.iter_mut().find_map(|saved| {
        let problem = saved.saver.problem();
        let is_new = problem != saved.reported;
        saved.reported.clone_from(&problem);
        problem.filter(|_| is_new).map(|p| format!("cannot save {}: {p}. Invar keeps trying.", saved.path))
    })
}

/// Saves what is left when the program ends. `problem` is the message with which it ends early, if it does. Returns the
/// message for the end.
pub(super) fn finish(mut problem: Option<String>) -> Option<String> {
    for mut saved in std::mem::take(&mut state().saved) {
        let closed = saved.saver.close();
        if super::tasks::invar_is_task() {
            // The program goes on without this thread.
            unsafe { super::invar_drop_object(saved.store.cast()) };
        }
        let Err(lost) = closed else { continue };
        problem = Some(match problem {
            None => saved.lost.replacen('\u{1}', &saved.path, 1).replacen('\u{1}', &lost, 1),
            Some(first) => {
                let message = format!("the last changes to {} are lost: {lost}", saved.path);
                // A message that has help ends with it.
                let (start, last) = first.trim_end().rsplit_once('\n').unwrap_or(("", &first));
                let gutter = first.lines().nth(1).map_or("", |l| l.split("-->").next().unwrap_or(""));
                if last.starts_with(&format!("{gutter} = help: ")) {
                    format!("{start}\n{last}; {message}\n")
                } else {
                    format!("{first}{gutter} = help: {message}\n")
                }
            }
        });
    }
    problem
}
