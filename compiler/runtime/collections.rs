//! Lists, maps and sets of compiled programs. Their elements lie next to each other, as the compiler lays them out, and a
//! `Type` says how to handle one.
//!
//! A function that takes a collection over can change it in place if nobody else holds it. The others only look.

use super::{Kind, Object, Text, invar_drop_object, invar_make_object, make, read};
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error, realloc};
use std::hash::{BuildHasher, RandomState};
use std::ptr::{NonNull, null, null_mut};
use std::sync::OnceLock;

/// What compiled code says about the elements of a collection. Each function gets the address of an element.
#[repr(C)]
pub struct Type {
    size: usize,
    /// Counts one more reference. `None` if elements are not counted.
    keep: Option<unsafe extern "C" fn(*const u8)>,
    drop: Option<unsafe extern "C" fn(*const u8)>,
    show: unsafe extern "C" fn(*const u8) -> *mut Text,
    equal: unsafe extern "C" fn(*const u8, *const u8) -> bool,
    hash: unsafe extern "C" fn(*const u8) -> u64,
    /// Negative, zero or positive. `None` if elements have no order.
    compare: Option<unsafe extern "C" fn(*const u8, *const u8) -> i32>,
    /// 1 if an element is an object or `none`, 2 if it is a text or `none`, and otherwise 0.
    holds: i64,
}

impl Type {
    pub(super) fn size(&self) -> usize {
        self.size
    }
    pub(super) fn holds_objects(&self) -> bool {
        self.holds == 1
    }
    pub(super) fn holds_text(&self) -> bool {
        self.holds == 2
    }
    #[allow(dead_code)]
    pub(super) unsafe fn same(&self, a: *const u8, b: *const u8) -> bool {
        unsafe { (self.equal)(a, b) }
    }
    #[allow(dead_code)]
    pub(super) unsafe fn text_of(&self, element: *const u8) -> *mut Text {
        unsafe { (self.show)(element) }
    }
    pub(super) unsafe fn keep(&self, element: *const u8) {
        if let Some(keep) = self.keep {
            unsafe { keep(element) };
        }
    }
    pub(super) unsafe fn drop(&self, element: *const u8) {
        if let Some(drop) = self.drop {
            unsafe { drop(element) };
        }
    }
}

/// Elements in a row. Compiled code reads the first two fields itself.
#[repr(C)]
struct Row {
    data: *mut u8,
    length: usize,
    room: usize,
}

impl Row {
    fn new() -> Row {
        Row { data: NonNull::<u128>::dangling().as_ptr().cast(), length: 0, room: 0 }
    }
    fn layout(ty: &Type, room: usize) -> Layout {
        room.checked_mul(ty.size).and_then(|size| Layout::from_size_align(size, 16).ok()).expect("a list is too long")
    }
    fn at(&self, ty: &Type, i: usize) -> *mut u8 {
        unsafe { self.data.add(i * ty.size) }
    }
    fn reserve(&mut self, ty: &Type, more: usize) {
        let wanted = self.length + more;
        if wanted <= self.room || ty.size == 0 {
            return;
        }
        let room = wanted.max(self.room * 2).max(4);
        let layout = Row::layout(ty, room);
        self.data = unsafe {
            if self.room == 0 { alloc(layout) } else { realloc(self.data, Row::layout(ty, self.room), layout.size()) }
        };
        if self.data.is_null() {
            handle_alloc_error(layout);
        }
        self.room = room;
    }
    /// Takes over the reference of an element.
    unsafe fn push(&mut self, ty: &Type, element: *const u8) {
        self.reserve(ty, 1);
        unsafe { self.at(ty, self.length).copy_from_nonoverlapping(element, ty.size) };
        self.length += 1;
    }
    /// Adds elements that stay where they are too.
    unsafe fn extend(&mut self, ty: &Type, from: *const u8, count: usize) {
        self.reserve(ty, count);
        unsafe {
            let to = self.at(ty, self.length);
            to.copy_from_nonoverlapping(from, count * ty.size);
            if ty.keep.is_some() {
                (0..count).for_each(|i| ty.keep(to.add(i * ty.size)));
            }
        }
        self.length += count;
    }
    unsafe fn remove(&mut self, ty: &Type, i: usize) {
        unsafe {
            let at = self.at(ty, i);
            ty.drop(at);
            at.copy_from(at.add(ty.size), (self.length - i - 1) * ty.size);
        }
        self.length -= 1;
    }
    /// Takes over the reference of an element, which comes before the one that is at `i` now.
    unsafe fn insert(&mut self, ty: &Type, i: usize, element: *const u8) {
        self.reserve(ty, 1);
        unsafe {
            let at = self.at(ty, i);
            at.add(ty.size).copy_from(at, (self.length - i) * ty.size);
            at.copy_from_nonoverlapping(element, ty.size);
        }
        self.length += 1;
    }
    unsafe fn for_each_held(&self, ty: &Type, work: &mut dyn FnMut(*const Object)) {
        if ty.holds_objects() {
            (0..self.length).for_each(|i| work(unsafe { *self.at(ty, i).cast::<*const Object>() }));
        }
    }
    /// The same elements, without a reference for each. Notes the places of those that have to be copied too.
    unsafe fn raw_copy(&self, ty: &Type, slots: &mut Vec<(*mut *mut Object, bool)>) -> Row {
        let mut new = Row::new();
        new.reserve(ty, self.length);
        unsafe { new.data.copy_from_nonoverlapping(self.data, self.length * ty.size) };
        new.length = self.length;
        if ty.holds != 0 {
            slots.extend((0..self.length).map(|i| (new.at(ty, i).cast(), ty.holds_text())));
        }
        new
    }
    unsafe fn free(&mut self, ty: &Type) {
        unsafe {
            if ty.drop.is_some() {
                (0..self.length).for_each(|i| ty.drop(self.at(ty, i)));
            }
            if self.room > 0 {
                dealloc(self.data, Row::layout(ty, self.room));
            }
        }
        *self = Row::new();
    }
}

fn kind_of(object: *const Object) -> &'static Kind {
    unsafe { (*object).kind }
}
fn first(kind: &Kind) -> &'static Type {
    unsafe { &*kind.first }
}

/// Written as `[a, b]`.
fn in_brackets(parts: impl Iterator<Item = String>) -> *mut Text {
    make(&["[", &parts.collect::<Vec<_>>().join(", "), "]"])
}
unsafe fn shown(ty: &Type, element: *const u8) -> String {
    unsafe {
        let text = (ty.show)(element);
        let shown = read(text).to_string();
        super::invar_drop(text);
        shown
    }
}

// ---------------------------------------------------------------- Lists

#[repr(C)]
pub struct List {
    object: Object,
    row: Row,
}

impl List {
    pub(super) fn length(&self) -> usize {
        self.row.length
    }
    pub(super) fn element(&self, i: usize) -> *const u8 {
        self.row.at(elements(self), i)
    }
    pub(super) unsafe fn raw_copy(&self, slots: &mut Vec<(*mut *mut Object, bool)>) -> *mut List {
        let list = invar_make_object(self.object.kind).cast::<List>();
        unsafe { (&raw mut (*list).row).write(self.row.raw_copy(elements(self), slots)) };
        list
    }
    /// Only for a list that nobody else holds.
    pub(super) unsafe fn insert(&mut self, i: usize, element: *const u8) {
        let ty = elements(self);
        unsafe { self.row.insert(ty, i, element) };
    }
    pub(super) unsafe fn for_each_held(&self, work: &mut dyn FnMut(*const Object)) {
        unsafe { self.row.for_each_held(elements(self), work) };
    }
}

fn elements(list: &List) -> &'static Type {
    first(list.object.kind)
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_make_list(kind: &'static Kind, room: usize) -> *mut List {
    let list = invar_make_object(kind).cast::<List>();
    unsafe {
        (&raw mut (*list).row).write(Row::new());
        (*list).row.reserve(first(kind), room);
    }
    list
}

unsafe fn copy_of(list: *const List, start: usize, end: usize) -> *mut List {
    unsafe {
        let ty = elements(&*list);
        let new = invar_make_list(kind_of(list.cast()), end - start);
        (*new).row.extend(ty, (*list).row.at(ty, start), end - start);
        new
    }
}

/// The same list, or a copy if somebody else holds it too. Takes it over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_unique_list(list: *mut List) -> *mut List {
    unsafe {
        if (*list).object.counter == 1 {
            return list;
        }
        let new = copy_of(list, 0, (*list).row.length);
        invar_drop_object(list.cast());
        new
    }
}

/// Adds an element to a list that nobody else holds, and takes the element over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_push(list: *mut List, element: *const u8) {
    unsafe { (*list).row.push(elements(&*list), element) }
}

/// `a + b`. Takes both over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_joined(a: *mut List, b: *mut List) -> *mut List {
    unsafe {
        let a = invar_unique_list(a);
        (*a).row.extend(elements(&*a), (*b).row.data, (*b).row.length);
        invar_drop_object(b.cast());
        a
    }
}

/// The elements from `start` up to but not including `end`, as far as there are any.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_part(list: *const List, start: usize, end: usize) -> *mut List {
    unsafe {
        let end = end.min((*list).row.length);
        copy_of(list, start.min(end), end)
    }
}

/// Takes the list over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_reverse(list: *mut List) -> *mut List {
    unsafe {
        let list = invar_unique_list(list);
        let (row, ty) = (&(*list).row, elements(&*list));
        for i in 0..row.length / 2 {
            std::ptr::swap_nonoverlapping(row.at(ty, i), row.at(ty, row.length - i - 1), ty.size);
        }
        list
    }
}

/// Takes the list over. It has an element at `i`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_remove_at(list: *mut List, i: usize) -> *mut List {
    unsafe {
        let list = invar_unique_list(list);
        (*list).row.remove(elements(&*list), i);
        list
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_contains(list: *const List, element: *const u8) -> bool {
    unsafe {
        let (row, ty) = (&(*list).row, elements(&*list));
        (0..row.length).any(|i| (ty.equal)(row.at(ty, i), element))
    }
}

/// The elements in the order of their keys. Those with equal keys stay in the order they have.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_sorted(list: *const List, keys: *const List) -> *mut List {
    unsafe {
        let (row, by, ty) = (&(*list).row, &(*keys).row, elements(&*list));
        let key = elements(&*keys);
        let compare = key.compare.expect("the keys have an order");
        let mut order: Vec<usize> = (0..row.length).collect();
        order.sort_by(|a, b| compare(by.at(key, *a), by.at(key, *b)).cmp(&0));
        let new = invar_make_list(kind_of(list.cast()), row.length);
        for i in order {
            (*new).row.extend(ty, row.at(ty, i), 1);
        }
        new
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_join_list(list: *const List, separator: *const Text) -> *mut Text {
    unsafe {
        let texts = std::slice::from_raw_parts((*list).row.data.cast::<*const Text>(), (*list).row.length);
        make(&[&texts.iter().map(|t| read(*t)).collect::<Vec<_>>().join(read(separator))])
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_free(object: *mut Object) {
    unsafe { (*object.cast::<List>()).row.free(first(kind_of(object))) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_show(object: *const Object) -> *mut Text {
    unsafe {
        let (row, ty) = (&(*object.cast::<List>()).row, first(kind_of(object)));
        in_brackets((0..row.length).map(|i| shown(ty, row.at(ty, i))))
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_equal(a: *const Object, b: *const Object) -> bool {
    unsafe {
        let (ty, a, b) = (first(kind_of(a)), &(*a.cast::<List>()).row, &(*b.cast::<List>()).row);
        a.length == b.length && (0..a.length).all(|i| (ty.equal)(a.at(ty, i), b.at(ty, i)))
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_list_hash(object: *const Object) -> u64 {
    unsafe {
        let (row, ty) = (&(*object.cast::<List>()).row, first(kind_of(object)));
        (0..row.length).fold(row.length as u64, |hash, i| invar_mix(hash, (ty.hash)(row.at(ty, i))))
    }
}

// ---------------------------------------------------------------- Lists of text

pub(super) fn texts<'t>(kind: &'static Kind, parts: impl Iterator<Item = &'t str>) -> *mut List {
    let list = invar_make_list(kind, 0);
    for part in parts {
        let text = make(&[part]);
        unsafe { invar_list_push(list, (&raw const text).cast()) };
    }
    list
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_split(text: *const Text, separator: *const Text, kind: &'static Kind) -> *mut List {
    unsafe { texts(kind, read(text).split(read(separator))) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_split_whitespace(text: *const Text, kind: &'static Kind) -> *mut List {
    unsafe { texts(kind, read(text).split_whitespace()) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_lines(text: *const Text, kind: &'static Kind) -> *mut List {
    unsafe { texts(kind, read(text).lines()) }
}
#[unsafe(no_mangle)]
pub extern "C" fn invar_args(kind: &'static Kind) -> *mut List {
    let args: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    texts(kind, args.iter().map(String::as_str))
}

// ---------------------------------------------------------------- Maps and sets

/// Remembers the order in which keys were added. A set is a map without values, whose kind has no second type.
#[repr(C)]
pub struct Map {
    object: Object,
    inside: *mut Inside,
}

struct Inside {
    keys: Row,
    values: Row,
    hashes: Vec<u64>,
    /// Where the entry with a certain hash is, counted from 1. Zero if there is none. Others with the same place follow.
    places: Vec<u32>,
}

fn second(kind: &Kind) -> Option<&'static Type> {
    unsafe { kind.second.as_ref() }
}

/// Differs each time a program runs, so that nobody can choose keys that all end up in the same place.
fn scatter(hash: u64) -> u64 {
    static SEED: OnceLock<u64> = OnceLock::new();
    let wide = u128::from(hash ^ SEED.get_or_init(|| RandomState::new().hash_one(0u8))) * 0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835;
    (wide >> 64) as u64 ^ wide as u64
}

impl Inside {
    unsafe fn find(&self, ty: &Type, key: *const u8, hash: u64) -> Option<usize> {
        if self.places.is_empty() {
            return None;
        }
        let mask = self.places.len() - 1;
        let mut place = hash as usize & mask;
        loop {
            let i = (self.places[place] as usize).checked_sub(1)?;
            if self.hashes[i] == hash && unsafe { (ty.equal)(self.keys.at(ty, i), key) } {
                return Some(i);
            }
            place = (place + 1) & mask;
        }
    }
    fn note(&mut self, i: usize) {
        let mask = self.places.len() - 1;
        let mut place = self.hashes[i] as usize & mask;
        while self.places[place] != 0 {
            place = (place + 1) & mask;
        }
        self.places[place] = u32::try_from(i + 1).expect("a map is too large");
    }
    fn note_all(&mut self) {
        // At most half full.
        let size = (self.hashes.len() * 2).next_power_of_two().max(8);
        self.places.clear();
        self.places.resize(size, 0);
        (0..self.hashes.len()).for_each(|i| self.note(i));
    }
    /// Takes the key and the value over.
    unsafe fn set(&mut self, kind: &Kind, key: *const u8, value: *const u8) {
        let ty = first(kind);
        unsafe {
            let hash = scatter((ty.hash)(key));
            if let Some(i) = self.find(ty, key, hash) {
                ty.drop(key);
                if let Some(ty) = second(kind) {
                    ty.drop(self.values.at(ty, i));
                    self.values.at(ty, i).copy_from_nonoverlapping(value, ty.size);
                }
                return;
            }
            self.keys.push(ty, key);
            if let Some(ty) = second(kind) {
                self.values.push(ty, value);
            }
            self.hashes.push(hash);
        }
        if self.hashes.len() * 2 > self.places.len() { self.note_all() } else { self.note(self.hashes.len() - 1) }
    }
}

/// The entries, by their number.
impl Map {
    pub(super) fn length(&self) -> usize {
        unsafe { inside(self).hashes.len() }
    }
    pub(super) fn key(&self, i: usize) -> *const u8 {
        unsafe { inside(self).keys.at(first(self.object.kind), i) }
    }
    pub(super) fn value(&self, i: usize) -> *const u8 {
        unsafe { inside(self).values.at(second(self.object.kind).expect("this is a map"), i) }
    }
    pub(super) unsafe fn for_each_held(&self, work: &mut dyn FnMut(*const Object)) {
        unsafe {
            inside(self).keys.for_each_held(first(self.object.kind), work);
            if let Some(ty) = second(self.object.kind) {
                inside(self).values.for_each_held(ty, work);
            }
        }
    }
    pub(super) unsafe fn raw_copy(&self, slots: &mut Vec<(*mut *mut Object, bool)>) -> *mut Map {
        let kind = self.object.kind;
        unsafe {
            let old = inside(self);
            let keys = old.keys.raw_copy(first(kind), slots);
            let values = second(kind).map_or_else(Row::new, |ty| old.values.raw_copy(ty, slots));
            let map = invar_make_object(kind).cast::<Map>();
            let inside = Inside { keys, values, hashes: old.hashes.clone(), places: old.places.clone() };
            (&raw mut (*map).inside).write(Box::into_raw(Box::new(inside)));
            map
        }
    }
    /// Drops a key that did not get into the map.
    pub(super) unsafe fn drop_key(&self, key: *const u8) {
        unsafe { first(self.object.kind).drop(key) }
    }
}

unsafe fn inside<'m>(map: *const Map) -> &'m mut Inside {
    unsafe { &mut *(*map).inside }
}
unsafe fn place_of(map: *const Map, key: *const u8) -> Option<usize> {
    unsafe {
        let ty = first(kind_of(map.cast()));
        inside(map).find(ty, key, scatter((ty.hash)(key)))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn invar_make_map(kind: &'static Kind) -> *mut Map {
    let map = invar_make_object(kind).cast::<Map>();
    let inside = Inside { keys: Row::new(), values: Row::new(), hashes: Vec::new(), places: Vec::new() };
    unsafe { (&raw mut (*map).inside).write(Box::into_raw(Box::new(inside))) };
    map
}

/// As `invar_unique_list`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_unique_map(map: *mut Map) -> *mut Map {
    unsafe {
        if (*map).object.counter == 1 {
            return map;
        }
        let kind = kind_of(map.cast());
        let new = invar_make_map(kind);
        let (from, to) = (inside(map), inside(new));
        to.keys.extend(first(kind), from.keys.data, from.keys.length);
        if let Some(ty) = second(kind) {
            to.values.extend(ty, from.values.data, from.values.length);
        }
        to.hashes.clone_from(&from.hashes);
        to.places.clone_from(&from.places);
        invar_drop_object(map.cast());
        new
    }
}

/// Changes a map that nobody else holds. Takes the key and the value over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_set(map: *mut Map, key: *const u8, value: *const u8) {
    unsafe { inside(map).set(kind_of(map.cast()), key, value) }
}

/// The address of the value, or null. In a set, it is that of the element.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_find(map: *const Map, key: *const u8) -> *mut u8 {
    unsafe {
        let (kind, inside) = (kind_of(map.cast()), inside(map));
        match (place_of(map, key), second(kind)) {
            (Some(i), Some(ty)) => inside.values.at(ty, i),
            (Some(i), None) => inside.keys.at(first(kind), i),
            (None, _) => null_mut(),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_length(map: *const Map) -> usize {
    unsafe { inside(map).keys.length }
}

/// Takes the map over, but not the key.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_remove(map: *mut Map, key: *const u8) -> *mut Map {
    unsafe {
        let Some(i) = place_of(map, key) else { return map };
        let map = invar_unique_map(map);
        let (kind, inside) = (kind_of(map.cast()), inside(map));
        inside.hashes.remove(i);
        // The key may be the element itself, so it goes last.
        if let Some(ty) = second(kind) {
            inside.values.remove(ty, i);
        }
        inside.keys.remove(first(kind), i);
        inside.note_all();
        map
    }
}

/// `kind` is that of the list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_keys(map: *const Map, kind: &'static Kind) -> *mut List {
    unsafe {
        let (row, list) = (&inside(map).keys, invar_make_list(kind, 0));
        (*list).row.extend(first(kind), row.data, row.length);
        list
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_values(map: *const Map, kind: &'static Kind) -> *mut List {
    unsafe {
        let (row, list) = (&inside(map).values, invar_make_list(kind, 0));
        (*list).row.extend(first(kind), row.data, row.length);
        list
    }
}

/// `kind` is that of the set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_to_set(list: *const List, kind: &'static Kind) -> *mut Map {
    unsafe {
        let set = invar_make_map(kind);
        add_all(set, &(*list).row);
        set
    }
}
unsafe fn add_all(set: *mut Map, row: &Row) {
    unsafe {
        let kind = kind_of(set.cast());
        let ty = first(kind);
        for i in 0..row.length {
            ty.keep(row.at(ty, i));
            inside(set).set(kind, row.at(ty, i), null());
        }
    }
}

/// `a + b`. Takes both over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_set_union(a: *mut Map, b: *mut Map) -> *mut Map {
    unsafe {
        let a = invar_unique_map(a);
        add_all(a, &inside(b).keys);
        invar_drop_object(b.cast());
        a
    }
}

/// The elements of `a` that `b` has, or those that it does not have. Takes both over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_set_filter(a: *mut Map, b: *mut Map, wanted: bool) -> *mut Map {
    unsafe {
        let kind = kind_of(a.cast());
        let (ty, row, new) = (first(kind), &inside(a).keys, invar_make_map(kind));
        for i in 0..row.length {
            let element = row.at(ty, i);
            if place_of(b, element).is_some() == wanted {
                ty.keep(element);
                inside(new).set(kind, element, null());
            }
        }
        invar_drop_object(a.cast());
        invar_drop_object(b.cast());
        new
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_is_subset(a: *const Map, b: *const Map) -> bool {
    unsafe {
        let (ty, row) = (first(kind_of(a.cast())), &inside(a).keys);
        (0..row.length).all(|i| place_of(b, row.at(ty, i)).is_some())
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_free(object: *mut Object) {
    unsafe {
        let kind = kind_of(object);
        let mut inside = Box::from_raw((*object.cast::<Map>()).inside);
        inside.keys.free(first(kind));
        if let Some(ty) = second(kind) {
            inside.values.free(ty);
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_show(object: *const Object) -> *mut Text {
    unsafe {
        let (kind, inside) = (kind_of(object), inside(object.cast()));
        let key = |i| shown(first(kind), inside.keys.at(first(kind), i));
        match second(kind) {
            Some(_) if inside.hashes.is_empty() => make(&["[:]"]),
            Some(ty) => in_brackets((0..inside.hashes.len()).map(|i| format!("{}: {}", key(i), shown(ty, inside.values.at(ty, i))))),
            None => in_brackets((0..inside.hashes.len()).map(key)),
        }
    }
}
/// The order does not matter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_equal(a: *const Object, b: *const Object) -> bool {
    unsafe {
        let (kind, a, b) = (kind_of(a), inside(a.cast()), inside(b.cast()));
        let key = first(kind);
        a.hashes.len() == b.hashes.len()
            && (0..a.hashes.len()).all(|i| {
                let found = b.find(key, a.keys.at(key, i), a.hashes[i]);
                found.is_some_and(|j| second(kind).is_none_or(|ty| (ty.equal)(a.values.at(ty, i), b.values.at(ty, j))))
            })
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_map_hash(object: *const Object) -> u64 {
    unsafe { inside(object.cast()).hashes.len() as u64 }
}

// ---------------------------------------------------------------- Hashes and order

/// One hash out of two.
#[unsafe(no_mangle)]
pub extern "C" fn invar_mix(a: u64, b: u64) -> u64 {
    let wide = u128::from(a ^ 0x2D35_8DCC_AA6C_78A5) * u128::from(b ^ 0x8BB8_4B93_962E_ACC9);
    (wide >> 64) as u64 ^ wide as u64 ^ a.rotate_left(23)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_hash_text(text: *const Text) -> u64 {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    if text.is_null() { 0 } else { STATE.get_or_init(RandomState::new).hash_one(unsafe { read(text) }) }
}
/// `none` is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_hash_object(object: *const Object) -> u64 {
    if object.is_null() { 0 } else { unsafe { (kind_of(object).hash)(object) } }
}
/// As `<`, but also places the `Float` that is not a number: after all others.
#[unsafe(no_mangle)]
pub extern "C" fn invar_compare_float(a: f64, b: f64) -> i32 {
    a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())) as i32
}
