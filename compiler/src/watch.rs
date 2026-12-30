//! Cells that notice when the program uses them, so that the circle collector can look at a large group of objects in
//! steps while the program goes on.

use std::cell::{Cell, Ref, RefCell, RefMut};

thread_local! {
    /// Whether the program used a watched cell of this thread.
    static TOUCHED: Cell<bool> = const { Cell::new(false) };
    /// Whether everything that is watched on this thread is known to be garbage.
    static CONDEMNED: Cell<bool> = const { Cell::new(false) };
}

/// Forgets what was noticed.
pub(crate) fn reset() {
    TOUCHED.set(false);
    CONDEMNED.set(false);
}
pub(crate) fn is_touched() -> bool {
    TOUCHED.get()
}
pub(crate) fn condemn(is_garbage: bool) {
    CONDEMNED.set(is_garbage);
}

/// As a `RefCell`, but it can be watched.
#[derive(Default)]
pub(crate) struct Watched<T> {
    cell: RefCell<T>,
    is_watched: Cell<bool>,
}

impl<T> From<T> for Watched<T> {
    fn from(value: T) -> Self {
        Watched { cell: RefCell::new(value), is_watched: Cell::new(false) }
    }
}

impl<T> Watched<T> {
    #[inline]
    fn touch(&self) {
        if self.is_watched.get() {
            self.is_watched.set(false);
            TOUCHED.set(true);
        }
    }
    #[inline]
    pub fn borrow(&self) -> Ref<'_, T> {
        self.touch();
        self.cell.borrow()
    }
    #[inline]
    pub fn borrow_mut(&self) -> RefMut<'_, T> {
        self.touch();
        self.cell.borrow_mut()
    }
    #[inline]
    pub fn replace(&self, value: T) -> T {
        self.touch();
        self.cell.replace(value)
    }
    pub fn take(&self) -> T
    where
        T: Default,
    {
        self.touch();
        self.cell.take()
    }
    pub fn get_mut(&mut self) -> &mut T {
        self.cell.get_mut()
    }
    pub fn into_inner(self) -> T {
        self.cell.into_inner()
    }

    /// Reads without being noticed. Whoever does this must not keep a reference to anything inside. Gives none while the
    /// value is being changed.
    pub fn peek(&self) -> Option<Ref<'_, T>> {
        self.cell.try_borrow().ok()
    }
    /// From now on, any use is noticed. Fails if something is using it already.
    pub fn watch(&self) -> bool {
        let is_free = self.cell.try_borrow_mut().is_ok();
        self.is_watched.set(is_free);
        is_free
    }
    pub fn unwatch(&self) {
        self.is_watched.set(false);
    }
    /// Whether this is part of garbage that is being taken apart.
    pub fn is_condemned(&self) -> bool {
        self.is_watched.get() && CONDEMNED.get()
    }
}
