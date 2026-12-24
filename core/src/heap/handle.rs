//! Values the embedder holds.
//!
//! The table is shared (`Rc`), not part of the borrowed heap: a [`Rooted`]
//! clones and drops at any time, also inside a host function or while a
//! collection runs, and one that outlives its heap releases into a table no
//! collection reads.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::value::Value;

/// An embedder-held value, released explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Handle(u32);

#[derive(Default)]
struct Slots {
    /// `EMPTY` when free.
    values: Vec<Value>,
    /// The [`Rooted`]s of each slot; 1 for a [`Handle`].
    owners: Vec<u32>,
    /// The realm that ran when each was made.
    realms: Vec<u32>,
    free: Vec<u32>,
}

#[derive(Default)]
pub struct HandleTable {
    slots: RefCell<Slots>,
    /// The heap is gone.
    closed: Cell<bool>,
    /// The running realm.
    pub(crate) realm: Cell<u32>,
    /// A handle was cleared because its realm was collected.
    buried: Cell<bool>,
}

impl HandleTable {
    pub fn create(&self, value: Value) -> Handle {
        debug_assert!(!value.is_empty(), "EMPTY marks a released handle");
        let mut slots = self.slots.borrow_mut();
        if let Some(index) = slots.free.pop() {
            slots.values[index as usize] = value;
            slots.owners[index as usize] = 1;
            slots.realms[index as usize] = self.realm.get();
            return Handle(index);
        }
        slots.values.push(value);
        slots.owners.push(1);
        slots.realms.push(self.realm.get());
        Handle(slots.values.len() as u32 - 1)
    }

    #[track_caller]
    pub fn get(&self, handle: Handle) -> Value {
        let value = self.slots.borrow().values[handle.0 as usize];
        debug_assert!(!value.is_empty(), "released handle");
        value
    }

    pub fn set(&self, handle: Handle, value: Value) {
        let slot = &mut self.slots.borrow_mut().values[handle.0 as usize];
        debug_assert!(!slot.is_empty(), "released handle");
        *slot = value;
    }

    pub fn release(&self, handle: Handle) {
        let slots = &mut *self.slots.borrow_mut();
        let slot = &mut slots.values[handle.0 as usize];
        assert!(!slot.is_empty(), "handle released twice");
        *slot = Value::EMPTY;
        slots.owners[handle.0 as usize] = 0;
        slots.free.push(handle.0);
    }

    /// Holds `value` as long as the result or a clone of it lives.
    pub fn root(self: &Rc<Self>, value: Value) -> Rooted {
        Rooted {
            slot: self.create(value).0,
            table: Rc::clone(self),
            value,
        }
    }

    pub fn live_count(&self) -> usize {
        let slots = self.slots.borrow();
        slots.values.len() - slots.free.len()
    }

    pub(super) fn storage_bytes(&self) -> usize {
        use super::report::storage;
        let slots = self.slots.borrow();
        storage(&slots.values)
            + storage(&slots.owners)
            + storage(&slots.realms)
            + storage(&slots.free)
    }

    pub(super) fn close(&self) {
        self.closed.set(true);
    }

    pub(super) fn slot_count(&self) -> usize {
        self.slots.borrow().values.len()
    }

    pub(super) fn owners(&self, slot: u32) -> u32 {
        self.slots.borrow().owners[slot as usize]
    }

    /// Calls `each` with every held value and its slot.
    pub(super) fn each(&self, mut each: impl FnMut(usize, Value)) {
        for (slot, &value) in self.slots.borrow().values.iter().enumerate() {
            if !value.is_empty() {
                each(slot, value);
            }
        }
    }

    /// As [`Self::each`], for the handles made while `realm` ran.
    pub(super) fn each_of(&self, realm: u32, mut each: impl FnMut(usize, Value)) {
        let slots = self.slots.borrow();
        for (slot, &value) in slots.values.iter().enumerate() {
            if slots.realms[slot] == realm && !value.is_empty() {
                each(slot, value);
            }
        }
    }

    pub(super) fn realm_of(&self, slot: usize) -> u32 {
        self.slots.borrow().realms[slot]
    }

    /// `realm` was collected: clears its handles to values that are not
    /// `alive`, and makes the others the first realm's.
    pub(super) fn bury(&self, realm: u32, alive: impl Fn(Value) -> bool) {
        let slots = &mut *self.slots.borrow_mut();
        for (slot, value) in slots.values.iter_mut().enumerate() {
            if slots.realms[slot] != realm || value.is_empty() {
                continue;
            }
            slots.realms[slot] = 0;
            if value.is_heap() && !alive(*value) {
                *value = Value::UNDEFINED;
                self.buried.set(true);
            }
        }
    }

    /// Clears the held values `dead` names.
    pub(super) fn clear(&self, mut dead: impl FnMut(usize, Value) -> bool) {
        for (slot, value) in self.slots.borrow_mut().values.iter_mut().enumerate() {
            if !value.is_empty() && dead(slot, *value) {
                *value = Value::UNDEFINED;
            }
        }
    }
}

/// A value held by its Rust owners. A clone is another owner of the same
/// slot; the last one to drop releases it.
pub struct Rooted {
    table: Rc<HandleTable>,
    /// The held value: it never changes, and objects do not move. Not to be
    /// used when it [is gone](Self::is_gone).
    value: Value,
    slot: u32,
}

impl Rooted {
    #[inline]
    pub fn value(&self) -> Value {
        self.value
    }

    /// Whether the value was collected with the realm in which it was rooted.
    #[inline]
    pub fn is_gone(&self) -> bool {
        self.table.buried.get()
            && self.value.is_heap()
            && self.table.slots.borrow().values[self.slot as usize] == Value::UNDEFINED
    }

    /// Whether this holds a value of the heap with `table`, one not
    /// [gone](Self::is_gone).
    #[inline]
    pub fn belongs_to(&self, table: &Rc<HandleTable>) -> bool {
        Rc::ptr_eq(&self.table, table) && !self.is_gone()
    }

    /// Whether both hold values of one heap, neither gone.
    pub fn same_heap(&self, other: &Rooted) -> bool {
        self.belongs_to(&other.table) && !other.is_gone()
    }

    /// Whether the heap is gone, and the value with it.
    pub fn is_orphan(&self) -> bool {
        self.table.closed.get()
    }

    pub(super) fn slot(&self) -> u32 {
        self.slot
    }
}

impl Clone for Rooted {
    #[inline]
    fn clone(&self) -> Self {
        self.table.slots.borrow_mut().owners[self.slot as usize] += 1;
        Rooted {
            table: Rc::clone(&self.table),
            value: self.value,
            slot: self.slot,
        }
    }
}

impl Drop for Rooted {
    #[inline]
    fn drop(&mut self) {
        let slots = &mut *self.table.slots.borrow_mut();
        let owners = &mut slots.owners[self.slot as usize];
        *owners -= 1;
        if *owners == 0 {
            slots.values[self.slot as usize] = Value::EMPTY;
            slots.free.push(self.slot);
        }
    }
}

impl core::fmt::Debug for Rooted {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.value.fmt(f)
    }
}
