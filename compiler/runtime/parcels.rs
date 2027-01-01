//! Copies of values that cross from one thread to another.
//!
//! Counters are only changed by the thread that an object belongs to, so nothing that is counted is ever shared. What is part of
//! the program itself has no counter, and everyone uses the same.

use super::collections::{List, Map, Type};
use super::tasks::copy_handle;
use super::{HANDLE, LIST, MAP, Object, Text, invar_drop, invar_drop_object, make_bytes, object_layout, raw};
use std::alloc::{alloc, handle_alloc_error};

/// Room for a value of any type.
pub(super) type Room = [u128; 8];

#[derive(Clone, Copy)]
enum Form {
    Nothing,
    Value(&'static Type),
    /// An object of any kind, such as an error or a closure.
    Object,
}

/// A value that belongs to no thread.
pub(super) struct Parcel {
    room: Room,
    form: Form,
}
// Nobody else has any part of it, and nobody changes it.
unsafe impl Send for Parcel {}
unsafe impl Sync for Parcel {}

/// A place that holds a text or an object, and whether it is a text.
type Slot = (*mut *mut Object, bool);

/// Replaces what these places hold, and everything in it, with copies.
unsafe fn copy_all(mut slots: Vec<Slot>) {
    unsafe {
        while let Some((slot, is_text)) = slots.pop() {
            let old = *slot;
            if old.is_null() || (*old).counter < 0 {
                continue;
            }
            *slot = if is_text { make_bytes(&[raw(old.cast())]).cast() } else { copy_object(old, &mut slots) };
        }
    }
}

/// A copy whose parts are still those of the old one. Notes the places of these.
unsafe fn copy_object(old: *mut Object, slots: &mut Vec<Slot>) -> *mut Object {
    unsafe {
        let kind = (*old).kind;
        match kind.id {
            LIST => return (*old.cast::<List>()).raw_copy(slots).cast(),
            MAP => return (*old.cast::<Map>()).raw_copy(slots).cast(),
            HANDLE => return copy_handle(old),
            _ => assert!(kind.entity.is_null(), "a value of one task went to another; this is a bug in Invar"),
        }
        let layout = object_layout(kind.size);
        let new = alloc(layout);
        if new.is_null() {
            handle_alloc_error(layout);
        }
        new.copy_from_nonoverlapping(old.cast(), kind.size);
        (*new.cast::<Object>()).counter = 1;
        if kind.drop_contents.is_some() {
            super::circles::leave_out(new.cast());
        }
        for i in 0..kind.link_count + kind.text_count {
            slots.push((new.add(*kind.links.add(i)).cast(), i >= kind.link_count));
        }
        new.cast()
    }
}

impl Parcel {
    pub(super) fn nothing() -> Parcel {
        Parcel { room: [0; 8], form: Form::Nothing }
    }
    /// A copy of a value. Without a type there is none.
    pub(super) unsafe fn pack(value: *const u8, ty: Option<&'static Type>) -> Parcel {
        let Some(ty) = ty else { return Parcel::nothing() };
        let mut parcel = Parcel { room: [0; 8], form: Form::Value(ty) };
        unsafe {
            parcel.room.as_mut_ptr().cast::<u8>().copy_from_nonoverlapping(value, ty.size());
            parcel.copy_parts();
        }
        parcel
    }
    pub(super) unsafe fn pack_object(object: *mut Object) -> Parcel {
        let mut parcel = Parcel { room: [0; 8], form: Form::Object };
        unsafe {
            parcel.room.as_mut_ptr().cast::<*mut Object>().write(object);
            parcel.copy_parts();
        }
        parcel
    }
    unsafe fn copy_parts(&mut self) {
        let is_text = match self.form {
            Form::Value(ty) if ty.holds_text() => true,
            Form::Value(ty) if !ty.holds_objects() => return,
            Form::Nothing => return,
            _ => false,
        };
        unsafe { copy_all(vec![(self.room.as_mut_ptr().cast(), is_text)]) };
    }
    fn size(&self) -> usize {
        match self.form {
            Form::Nothing => 0,
            Form::Value(ty) => ty.size(),
            Form::Object => size_of::<*mut Object>(),
        }
    }
    /// Puts a copy of the value somewhere.
    pub(super) unsafe fn unpack(&self, out: *mut u8) {
        let mut copy = Parcel { room: self.room, form: self.form };
        unsafe {
            copy.copy_parts();
            copy.take(out);
        }
    }
    pub(super) unsafe fn unpack_object(&self) -> *mut Object {
        let mut out = std::ptr::null_mut::<Object>();
        unsafe { self.unpack((&raw mut out).cast()) };
        out
    }
    /// Puts the value itself somewhere.
    pub(super) unsafe fn take(self, out: *mut u8) {
        unsafe { out.copy_from_nonoverlapping(self.room.as_ptr().cast(), self.size()) };
        std::mem::forget(self);
    }
    pub(super) unsafe fn take_object(self) -> *mut Object {
        let mut out = std::ptr::null_mut::<Object>();
        unsafe { self.take((&raw mut out).cast()) };
        out
    }
}

impl Drop for Parcel {
    fn drop(&mut self) {
        let held = self.room.as_ptr().cast::<*mut Object>();
        unsafe {
            match self.form {
                Form::Value(ty) if ty.holds_text() => invar_drop((*held).cast::<Text>()),
                Form::Value(ty) if !ty.holds_objects() => {}
                Form::Nothing => {}
                _ => invar_drop_object(*held),
            }
        }
    }
}
