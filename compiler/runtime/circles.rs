//! Finds and frees objects that refer to each other in a circle.
//!
//! Their counters never reach zero. Every circle goes through an entity or the box of a variable, because nothing else can
//! change after it was made. All of these are known. The search starts from them and counts how often each object is
//! referred to from inside. An object whose counter is higher is used from outside, by a variable for example, and so is
//! everything that it leads to. The others are garbage.
//!
//! A search looks at everything there is. It runs each time the number of entities and boxes has doubled, so its cost is in
//! proportion to that of making them. Unlike the interpreter, it does not work in small steps yet.

use super::entities::{all_entities, can_search};
use super::{Kind, Object, for_each_held, invar_drop_object};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;

/// A search does not pay before there are this many entities and boxes.
const FEW: usize = 1000;

/// What the box of a variable starts with. The variable follows.
#[repr(C)]
pub struct Holder {
    object: Object,
    /// Its place in the list of all boxes.
    place: usize,
}

struct State {
    boxes: Vec<*mut Holder>,
    /// How many entities there are.
    entities: usize,
    search_at: usize,
}

// Each thread has its own.
thread_local! {
    static STATE: UnsafeCell<ManuallyDrop<State>> = const { UnsafeCell::new(ManuallyDrop::new(EMPTY)) };
}
const EMPTY: State = State { boxes: Vec::new(), entities: 0, search_at: FEW };

#[allow(clippy::mut_from_ref)]
fn state() -> &'static mut State {
    STATE.with(|s| unsafe { &mut *s.get() })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_add_box(holder: *mut Holder) {
    let s = state();
    unsafe { (*holder).place = s.boxes.len() };
    s.boxes.push(holder);
    search_if_due();
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn invar_forget_box(holder: *mut Holder) {
    let s = state();
    unsafe {
        let place = (*holder).place;
        if place == ALONE {
            return;
        }
        s.boxes.swap_remove(place);
        if let Some(moved) = s.boxes.get(place) {
            (**moved).place = place;
        }
    }
}

/// The place of a box that is in no list. Its variable never changes, so it is part of no circle.
const ALONE: usize = usize::MAX;
pub(super) unsafe fn leave_out(holder: *mut Holder) {
    unsafe { (*holder).place = ALONE };
}

pub(super) fn entity_added() {
    state().entities += 1;
    search_if_due();
}
pub(super) fn entity_gone() {
    state().entities -= 1;
}

fn search_if_due() {
    let s = state();
    // During an action or while a rule is checked, the runtime has addresses that are not counted.
    if s.boxes.len() + s.entities >= s.search_at && can_search() {
        invar_free_circles();
    }
}

/// What a search knows about an object.
#[derive(Default)]
struct Seen {
    inside: i64,
    is_used: bool,
}

/// Frees every circle that nothing else refers to.
#[unsafe(no_mangle)]
pub extern "C" fn invar_free_circles() {
    let mut roots: Vec<*mut Object> = state().boxes.iter().map(|b| b.cast()).collect();
    roots.extend(all_entities());
    let mut seen: HashMap<*const Object, Seen> = HashMap::with_capacity(roots.len() * 2);
    let mut waiting: Vec<*const Object> = Vec::new();
    for root in &roots {
        seen.insert(root.cast_const(), Seen::default());
        waiting.push(*root);
    }
    // Objects that are part of the program lead nowhere and are never freed.
    let counts = |object: *const Object| !object.is_null() && unsafe { (*object).counter >= 0 };
    while let Some(object) = waiting.pop() {
        unsafe {
            for_each_held(object, |held| {
                if counts(held) {
                    seen.entry(held).or_insert_with(|| {
                        waiting.push(held);
                        Seen::default()
                    }).inside += 1;
                }
            });
        }
    }
    for (object, found) in &mut seen {
        if unsafe { (**object).counter } > found.inside {
            found.is_used = true;
            waiting.push(*object);
        }
    }
    while let Some(object) = waiting.pop() {
        unsafe {
            for_each_held(object, |held| {
                if let Some(found) = seen.get_mut(&held)
                    && !found.is_used
                {
                    found.is_used = true;
                    waiting.push(held);
                }
            });
        }
    }

    // Emptying the entities and boxes breaks every circle. Nothing may free one of them before all are empty.
    roots.retain(|root| !seen[&root.cast_const()].is_used);
    unsafe {
        for root in &roots {
            (**root).counter += 1;
        }
        for root in &roots {
            let kind: &Kind = (**root).kind;
            if let Some(empty) = kind.drop_contents {
                empty(*root);
                // No text and no object, which can be dropped again.
                root.cast::<u8>().add(kind.start).write_bytes(0, kind.size - kind.start);
            }
        }
        for root in &roots {
            invar_drop_object(*root);
        }
    }
    let s = state();
    s.search_at = ((s.boxes.len() + s.entities) * 2).max(FEW);
}

pub(super) fn end_thread() {
    *state() = EMPTY;
}
