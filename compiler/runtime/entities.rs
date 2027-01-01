//! Entities, stores and actions of compiled programs.
//!
//! Every entity is in a list of all entities, in the order in which they were made. While an action runs, each change is
//! noted in a log, so that it can be undone. After the outermost action, the log also says which rules to check.

use super::collections::{List, Map, Type, invar_list_push, invar_make_list, invar_map_remove, invar_remove_at, invar_unique_list, invar_unique_map};
use super::circles::{entity_added, entity_gone};
use super::parcels::Room;
use super::{Kind, Object, Text, invar_drop_object, invar_keep, invar_make_object, make, read, stop};
use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::mem::ManuallyDrop;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI64, Ordering};

/// What every entity starts with. Its fields follow, and then the tables of a store.
#[repr(C)]
pub struct Entity {
    object: Object,
    id: i64,
    /// `STORED` and `REMOVED`.
    state: i64,
    /// The store whose table holds it. Only its address matters.
    owner: *const Entity,
    before: *mut Entity,
    after: *mut Entity,
    /// Its place in `wide`, counted from 1, or 0.
    wide: usize,
}

/// Kept in a table, or a store itself.
const STORED: i64 = 1;
const REMOVED: i64 = 2;

/// What compiled code says about a type of entity.
#[repr(C)]
pub struct Info {
    name: &'static Text,
    /// Gives the text of the first rule that an entity breaks, or null. `None` if there are no rules.
    rules: Option<unsafe extern "C" fn(*mut Entity) -> *const Text>,
    is_store: i64,
    in_table: i64,
    fields: *const Field,
    count: usize,
}

#[repr(C)]
pub struct Field {
    offset: usize,
    ty: &'static Type,
    /// What happens to a link in this field when its target is removed: one of the constants below.
    link: i64,
}

const OPTIONAL: i64 = 1;
const IN_LIST: i64 = 2;
const IN_SET: i64 = 3;

fn info(entity: *const Entity) -> &'static Info {
    unsafe { &*(*entity).object.kind.entity }
}
fn name(entity: *const Entity) -> &'static str {
    unsafe { read(info(entity).name) }
}
fn fields(entity: *const Entity) -> &'static [Field] {
    unsafe { std::slice::from_raw_parts(info(entity).fields, info(entity).count) }
}
fn at(entity: *const Entity, offset: usize) -> *mut u8 {
    unsafe { entity.cast::<u8>().add(offset).cast_mut() }
}
fn has(entity: *const Entity, state: i64) -> bool {
    unsafe { (*entity).state & state != 0 }
}

/// One change made by an action. It holds a reference to each entity in it.
enum Change {
    /// The value that a field had.
    Field(*mut Entity, usize, &'static Type, Room),
    /// An entity, and the message for when it was not added to its table.
    Created(*mut Entity, *const Text),
    /// Store, place of the table and entity.
    Added(*mut Entity, usize, *mut Entity),
    /// Store, place of the table, place in it and entity.
    Removed(*mut Entity, usize, usize, *mut Entity),
}

/// An action that is running.
struct Mark {
    /// The length of the log when it started.
    start: usize,
    /// Fields whose old values are already in the log.
    saved: HashSet<(usize, usize)>,
}

struct State {
    first: *mut Entity,
    last: *mut Entity,
    /// In the order in which they were made.
    stores: Vec<*mut Entity>,
    log: Vec<Change>,
    marks: Vec<Mark>,
    /// Entities with rules that read other entities, so any change may affect them. Null for those that are gone.
    wide: Vec<*mut Entity>,
    /// The rule that is being checked has read something else than its own entity.
    reads_others: bool,
    /// Entities of a file are being made.
    is_opening: bool,
}

// Each thread has its own.
thread_local! {
    static STATE: UnsafeCell<ManuallyDrop<State>> = const { UnsafeCell::new(ManuallyDrop::new(EMPTY)) };
}
const EMPTY: State = State {
    first: null_mut(),
    last: null_mut(),
    stores: Vec::new(),
    log: Vec::new(),
    marks: Vec::new(),
    wide: Vec::new(),
    reads_others: false,
    is_opening: false,
};

/// No two entities have the same one, in whichever task they were made.
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

/// Nobody may hold this while code runs that can get here again: rules, and dropping references.
#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    STATE.with(|s| unsafe { &mut *s.get() })
}

// Where this thread has the entity whose rule is being checked, or null. Compiled code looks there before it reads an entity.
unsafe extern "C" {
    fn invar_reading_place() -> *mut *const Entity;
}
fn reading() -> *const Entity {
    unsafe { *invar_reading_place() }
}
fn set_reading(entity: *const Entity) {
    unsafe { *invar_reading_place() = entity };
}

/// Called when a rule is being checked and code reads an entity, or anything that depends on all of them, for null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_reads(entity: *const Entity) {
    state().reads_others |= entity != reading();
}

/// Whether no action is running and no rule is being checked.
pub(super) fn can_search() -> bool {
    state().marks.is_empty() && reading().is_null() && !state().is_opening
}
pub(super) fn all_entities() -> impl Iterator<Item = *mut Object> {
    let some = |entity: *mut Entity| (!entity.is_null()).then_some(entity);
    std::iter::successors(some(state().first), move |e| some(unsafe { (**e).after })).map(|e| e.cast())
}

unsafe fn keep(entity: *mut Entity) {
    unsafe { invar_keep(entity.cast()) };
}
unsafe fn release(entity: *mut Entity) {
    unsafe { invar_drop_object(entity.cast()) };
}

// ---------------------------------------------------------------- Making

/// Puts an entity at the end of the list of all entities.
unsafe fn link(entity: *mut Entity, id: i64) {
    let s = state();
    unsafe {
        (*entity).id = id;
        (*entity).state = 0;
        (*entity).owner = null();
        (*entity).wide = 0;
        (*entity).before = s.last;
        (*entity).after = null_mut();
        match s.last.as_mut() {
            Some(last) => last.after = entity,
            None => s.first = entity,
        }
        s.last = entity;
        if info(entity).is_store != 0 {
            (*entity).state = STORED;
            (*entity).owner = entity;
            s.stores.push(entity);
        }
    }
}

/// Takes a new entity into account, whose fields have their values. `unadded` is the message for when an action leaves it out of
/// its table, and `broken` that for when it breaks its own rule at once, with `\u{1}` where the rule goes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_add_entity(entity: *mut Entity, unadded: *const Text, broken: *const Text) {
    let s = state();
    unsafe {
        link(entity, NEXT_ID.fetch_add(1, Ordering::Relaxed));
        if !s.marks.is_empty() {
            keep(entity);
            s.log.push(Change::Created(entity, unadded));
        } else if info(entity).rules.is_some() {
            let (rule, wide) = broken_rule(entity);
            if !rule.is_null() {
                stop(&read(broken).replacen('\u{1}', read(rule), 1));
            }
            if wide {
                note_wide(entity);
            }
        }
    }
    entity_added();
}

pub(super) fn note_wide(entity: *mut Entity) {
    let wide = &mut state().wide;
    wide.push(entity);
    unsafe { (*entity).wide = wide.len() };
}

/// An entity is being freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_forget_entity(entity: *mut Entity) {
    entity_gone();
    let s = state();
    unsafe {
        let Entity { before, after, wide, .. } = *entity;
        match before.as_mut() {
            Some(before) => before.after = after,
            None => s.first = after,
        }
        match after.as_mut() {
            Some(after) => after.before = before,
            None => s.last = before,
        }
        if wide > 0 {
            s.wide[wide - 1] = null_mut();
        }
        if info(entity).is_store != 0 {
            s.stores.retain(|store| *store != entity);
        }
    }
}

// ---------------------------------------------------------------- Actions

#[unsafe(no_mangle)]
pub extern "C" fn invar_begin_action() {
    let s = state();
    s.marks.push(Mark { start: s.log.len(), saved: HashSet::new() });
}

/// Notes the value a field has before the running action changes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_save_field(entity: *mut Entity, offset: usize, ty: &'static Type) {
    let s = state();
    let Some(mark) = s.marks.last_mut() else { return };
    if mark.saved.insert((entity as usize, offset)) {
        let mut old: Room = [0; 8];
        unsafe {
            old.as_mut_ptr().cast::<u8>().copy_from_nonoverlapping(at(entity, offset), ty.size());
            ty.keep(old.as_ptr().cast());
            keep(entity);
        }
        s.log.push(Change::Field(entity, offset, ty, old));
    }
}

/// Ends an action that went well so far. After the outermost one, this checks the rules. The result is 0 if all is well, 1 for
/// `NotAllowed` and 2 for `RuleBroken`, and then `message` gets the message and the action has to be undone.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_end_action(message: *mut *const Text) -> i32 {
    if state().marks.len() == 1 {
        if let Err((error, text)) = unsafe { check_rules() } {
            unsafe { *message = text };
            return error;
        }
        if let Err(problem) = super::stores::save_changes() {
            unsafe { *message = make(&[&problem]) };
            return NOT_ALLOWED;
        }
    }
    unsafe { leave_action() };
    0
}

/// Undoes everything since the innermost running action started, and ends it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_undo_action() {
    let start = state().marks.last().map_or(0, |m| m.start);
    while state().log.len() > start {
        let Some(change) = state().log.pop() else { break };
        unsafe {
            match change {
                Change::Field(entity, offset, ty, old) => {
                    let place = at(entity, offset);
                    let mut new: Room = [0; 8];
                    new.as_mut_ptr().cast::<u8>().copy_from_nonoverlapping(place, ty.size());
                    place.copy_from_nonoverlapping(old.as_ptr().cast(), ty.size());
                    ty.drop(new.as_ptr().cast());
                    release(entity);
                }
                Change::Created(entity, _) => release(entity),
                Change::Added(store, table, item) => {
                    let place = at(store, table).cast::<*mut List>();
                    if let Some(i) = position(*place, item) {
                        *place = invar_remove_at(*place, i);
                    }
                    (*item).state &= !STORED;
                    (*item).owner = null();
                    release(store);
                    release(item);
                }
                Change::Removed(store, table, i, item) => {
                    let place = at(store, table).cast::<*mut List>();
                    *place = invar_unique_list(*place);
                    // The reference of the log goes back into the table.
                    (**place).insert(i, (&raw const item).cast());
                    (*item).state = ((*item).state & !REMOVED) | STORED;
                    release(store);
                }
            }
        }
    }
    unsafe { leave_action() };
}

unsafe fn leave_action() {
    state().marks.pop();
    if !state().marks.is_empty() {
        return;
    }
    for change in std::mem::take(&mut state().log) {
        unsafe {
            match change {
                Change::Field(entity, _, ty, old) => {
                    ty.drop(old.as_ptr().cast());
                    release(entity);
                }
                Change::Created(entity, _) => release(entity),
                Change::Added(store, _, item) | Change::Removed(store, _, _, item) => {
                    release(store);
                    release(item);
                }
            }
        }
    }
}

const NOT_ALLOWED: i32 = 1;
const RULE_BROKEN: i32 = 2;

/// Checks every rule that the finished action may have affected.
unsafe fn check_rules() -> Result<(), (i32, *const Text)> {
    let mut seen = HashSet::new();
    let mut waiting: Vec<*mut Entity> = Vec::new();
    let mut see = |entity: *mut Entity| {
        if seen.insert(entity) {
            waiting.push(entity);
        }
    };
    for change in &state().log {
        match *change {
            Change::Field(entity, ..) => see(entity),
            Change::Created(entity, unadded) => {
                if info(entity).in_table != 0 && !has(entity, STORED | REMOVED) {
                    stop(unsafe { read(unadded) });
                }
                see(entity);
            }
            Change::Added(store, _, item) | Change::Removed(store, _, _, item) => {
                see(store);
                see(item);
            }
        }
    }
    if state().log.is_empty() {
        return Ok(());
    }
    state().wide.iter().filter(|e| !e.is_null() && !has(**e, REMOVED)).for_each(|e| see(*e));
    let mut wide = Vec::new();
    for entity in waiting {
        if has(entity, REMOVED) {
            continue;
        }
        if has(entity, STORED) {
            let owner = unsafe { (*entity).owner };
            let refuse = |found: *const Entity, what: &str, end: &str| {
                let text = format!("a `{}` cannot hold a {what}`{}`{end}", name(entity), name(found));
                Err((NOT_ALLOWED, make(&[&text]).cast_const()))
            };
            if let Some(found) = find_held(entity, |e| has(e, REMOVED)) {
                return refuse(found, "removed ", "");
            }
            if let Some(found) = find_held(entity, |e| unsafe { !(*e).owner.is_null() && (*e).owner != owner }) {
                return refuse(found, "", " of another store");
            }
        }
        let (broken, reads_others) = unsafe { broken_rule(entity) };
        if !broken.is_null() {
            return Err((RULE_BROKEN, broken));
        }
        if reads_others {
            wide.push(entity);
        }
    }
    for entity in std::mem::take(&mut state().wide) {
        if let Some(entity) = unsafe { entity.as_mut() } {
            entity.wide = 0;
        }
    }
    wide.into_iter().for_each(note_wide);
    Ok(())
}

/// The text of the first rule that an entity breaks, and whether its rules read other entities.
pub(super) unsafe fn broken_rule(entity: *mut Entity) -> (*const Text, bool) {
    let Some(rules) = info(entity).rules else { return (null(), false) };
    unsafe {
        state().reads_others = false;
        set_reading(entity);
        let broken = rules(entity);
        set_reading(null());
        (broken, state().reads_others)
    }
}

// ---------------------------------------------------------------- Links

/// The first entity in the fields of another that passes a test. It looks into values, but not into entities and functions.
fn find_held(holder: *const Entity, mut test: impl FnMut(*const Entity) -> bool) -> Option<*const Entity> {
    fields(holder).iter().find_map(|field| find_inside(holder, field, &mut test))
}
fn find_inside(holder: *const Entity, field: &Field, test: &mut dyn FnMut(*const Entity) -> bool) -> Option<*const Entity> {
    if !field.ty.holds_objects() {
        return None;
    }
    let mut waiting = vec![unsafe { *at(holder, field.offset).cast::<*const Object>() }];
    while let Some(object) = waiting.pop() {
        let Some(kind) = (unsafe { object.as_ref().map(|o| o.kind) }) else { continue };
        if !kind.entity.is_null() {
            if test(object.cast()) {
                return Some(object.cast());
            }
        } else if kind.id != super::FUNCTION {
            let start = waiting.len();
            unsafe { super::for_each_held(object, |held| waiting.push(held)) };
            waiting[start..].reverse();
        }
    }
    None
}

fn position(list: *const List, item: *const Entity) -> Option<usize> {
    // Usually the entity was added recently.
    let list = unsafe { &*list };
    (0..list.length()).rev().find(|i| unsafe { *list.element(*i).cast::<*const Entity>() == item })
}

/// `customers.add(item)`. The messages are for an entity that is in another store, and for one that was removed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_table_add(store: *mut Entity, table: usize, item: *mut Entity, elsewhere: *const Text, removed: *const Text) {
    unsafe {
        let place = at(store, table).cast::<*mut List>();
        if has(item, STORED) {
            if position(*place, item).is_some() {
                return;
            }
            stop(read(elsewhere));
        }
        if has(item, REMOVED) {
            stop(read(removed));
        }
        *place = invar_unique_list(*place);
        keep(item);
        invar_list_push(*place, (&raw const item).cast());
        (*item).state |= STORED;
        (*item).owner = store;
        keep(store);
        keep(item);
        state().log.push(Change::Added(store, table, item));
    }
}

/// `customers.remove(item)`. If something still needs it, the result is a message.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_table_remove(store: *mut Entity, table: usize, item: *mut Entity) -> *mut Text {
    unsafe {
        let place = at(store, table).cast::<*mut List>();
        let Some(i) = has(item, STORED).then(|| position(*place, item)).flatten() else { return null_mut() };
        if let Err(message) = unlink(item) {
            return make(&[&message]);
        }
        // The log takes over the reference of the table.
        keep(item);
        *place = invar_remove_at(*place, i);
        (*item).state = ((*item).state & !STORED) | REMOVED;
        keep(store);
        state().log.push(Change::Removed(store, table, i, item));
    }
    null_mut()
}

/// Clears the links to an entity that is about to be removed, or fails if one of them is required.
unsafe fn unlink(item: *mut Entity) -> Result<(), String> {
    let mut changes = Vec::new();
    let mut next = state().first;
    while !next.is_null() {
        let holder = next;
        next = unsafe { (*holder).after };
        if holder == item || has(holder, REMOVED) {
            continue;
        }
        for field in fields(holder) {
            if find_inside(holder, field, &mut |e| std::ptr::eq(e, item)).is_none() {
                continue;
            }
            if field.link != 0 {
                changes.push((holder, field));
            } else if has(holder, STORED) {
                return Err(format!("a `{}` still needs this `{}`", name(holder), name(item)));
            }
        }
    }
    for (holder, field) in changes {
        unsafe {
            invar_save_field(holder, field.offset, field.ty);
            let place = at(holder, field.offset);
            match field.link {
                OPTIONAL => {
                    *place.cast::<*mut Entity>() = null_mut();
                    release(item);
                }
                IN_LIST => {
                    let place = place.cast::<*mut List>();
                    while let Some(i) = position(*place, item) {
                        *place = invar_remove_at(*place, i);
                    }
                }
                IN_SET => {
                    let place = place.cast::<*mut Map>();
                    *place = invar_map_remove(invar_unique_map(*place), (&raw const item).cast());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Every entity in the table at `table` of each store of a kind, whose field at `field` links to `target`. `list` is the kind of
/// the result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_many(target: *const Entity, store: &'static Kind, table: usize, field: usize, list: &'static Kind) -> *mut List {
    unsafe {
        if !reading().is_null() {
            invar_reads(null());
        }
        let found = invar_make_list(list, 0);
        for holder in state().stores.iter().filter(|s| std::ptr::eq((***s).object.kind, store)) {
            let items = &**at(*holder, table).cast::<*const List>();
            for i in 0..items.length() {
                let item = *items.element(i).cast::<*mut Entity>();
                if *at(item, field).cast::<*const Entity>() == target {
                    keep(item);
                    invar_list_push(found, (&raw const item).cast());
                }
            }
        }
        found
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_was_removed(entity: *const Entity) -> bool {
    has(entity, REMOVED)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_entity_show(entity: *const Object) -> *mut Text {
    let entity = entity.cast::<Entity>();
    make(&[name(entity), " ", &unsafe { (*entity).id }.to_string()])
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_entity_equal(a: *const Object, b: *const Object) -> bool {
    a == b
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_entity_hash(entity: *const Object) -> u64 {
    unsafe { (*entity.cast::<Entity>()).id as u64 }
}

// ---------------------------------------------------------------- For stores in files

impl Entity {
    pub(super) fn id(&self) -> u64 {
        self.id as u64
    }
    pub(super) fn owner(&self) -> *const Entity {
        self.owner
    }
    pub(super) fn set_owner(&mut self, store: *const Entity) {
        self.owner = store;
    }
    pub(super) fn kind(&self) -> &'static Kind {
        self.object.kind
    }
}

/// Makes an entity that a file has. All of its fields are empty.
pub(super) unsafe fn plant(kind: &'static Kind, id: u64) -> *mut Entity {
    let object = invar_make_object(kind);
    let entity = object.cast::<Entity>();
    unsafe {
        object.cast::<u8>().add(kind.start).write_bytes(0, kind.size - kind.start);
        link(entity, id as i64);
        (*entity).state = STORED;
    }
    entity_added();
    entity
}
/// Nothing may be freed by a search while entities are made that nobody holds yet.
pub(super) fn set_opening(is_opening: bool) {
    state().is_opening = is_opening;
}
pub(super) fn next_id() -> u64 {
    NEXT_ID.load(Ordering::Relaxed) as u64
}
/// An `id` of a file is never used again.
pub(super) fn take_next_id(next: u64) {
    NEXT_ID.fetch_max(next as i64, Ordering::Relaxed);
}

pub(super) struct Changed {
    pub entity: *mut Entity,
    pub was_removed: bool,
}
/// What the running actions changed. Those that were added come first, in that order, because rows are made in the order in
/// which a table got them.
pub(super) fn changes() -> Vec<Changed> {
    let log = &state().log;
    let added = log.iter().filter_map(|c| if let Change::Added(_, _, item) = c { Some(*item) } else { None });
    let others = log.iter().map(|c| match c {
        Change::Field(entity, ..) | Change::Created(entity, _) | Change::Added(_, _, entity) | Change::Removed(.., entity) => *entity,
    });
    added.chain(others).map(|entity| Changed { entity, was_removed: has(entity, REMOVED) }).collect()
}

// ---------------------------------------------------------------- Tasks

pub(super) fn is_acting() -> bool {
    !state().marks.is_empty()
}
/// Undoes what is going on, because the code that did it has crashed.
pub(super) fn leave_everything() {
    set_reading(null());
    while is_acting() {
        unsafe { invar_undo_action() };
    }
}
pub(super) fn end_thread() {
    *state() = EMPTY;
}
