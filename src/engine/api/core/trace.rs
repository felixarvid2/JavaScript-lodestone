//! Rust values the collector follows: host objects whose data owns
//! JavaScript values without keeping them alive on its own.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Deref;
use std::rc::{Rc, Weak};

use oxide_core::ObjectId;
use oxide_core::heap::host::HostTracer;

use super::runtime::Shared;
use super::value::{CallableRef, ObjectRef, Slot, SymbolRef, Value};

/// A Rust value that names the JavaScript values it owns.
///
/// Held in a host object made by [`Js::new_traced_object`](super::Js::new_traced_object)
/// or in a [`Traced`], such a value keeps what it owns alive only while it is
/// itself reachable, so a listener that holds its own target is collected
/// with it. The same references outside such a value stay roots.
///
/// An implementation passes each field that can own a value to
/// [`Tracer::visit`] exactly once, and calls nothing else. A field left out
/// is a root as long as the value lives (a possible leak); a field visited
/// twice may be collected too early.
pub trait Trace {
    fn trace(&self, tracer: &mut Tracer<'_, '_>);

    /// Drops what the value owns. The collector clears each visited
    /// `RefCell` of a dead value this way when only other dead values own
    /// it, so a ring of [`Traced`]s is freed. Containers and [`Value`] have
    /// it; a type of its own in a `RefCell` needs it only when it can close
    /// such a ring.
    fn clear(&mut self) {}
}

/// What [`Trace::trace`] reports to.
pub struct Tracer<'a, 'h>(&'a mut HostTracer<'h>);

impl Tracer<'_, '_> {
    pub fn visit(&mut self, owned: &(impl Trace + ?Sized)) {
        owned.trace(self);
    }

    fn slot(&mut self, slot: &Rc<Slot>) {
        if self.is_own(&slot.shared) {
            self.0.handle(slot.handle, Rc::strong_count(slot));
        }
    }

    fn is_own(&self, shared: &Weak<Shared>) -> bool {
        embedder(shared.as_ptr()) == self.0.embedder()
    }
}

/// The number the core knows a runtime by.
pub(crate) fn embedder(shared: *const Shared) -> usize {
    shared.addr()
}

pub(crate) fn trace_datum<T: Trace + 'static>(
    data: &dyn std::any::Any,
    tracer: &mut HostTracer<'_>,
) {
    let data = data.downcast_ref::<T>().expect("the datum's own type");
    data.trace(&mut Tracer(tracer));
}

/// A shared Rust value of a runtime that the collector follows: an `Rc` whose
/// cycles are collected, also through JavaScript objects. Made by
/// [`Js::new_traced`](super::Js::new_traced).
pub struct Traced<T> {
    pub(crate) data: Rc<T>,
    /// The object that holds the datum in the heap.
    pub(crate) object: ObjectId,
    pub(crate) shared: Weak<Shared>,
}

impl<T> Traced<T> {
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.data, &other.data)
    }

    pub fn downgrade(&self) -> WeakTraced<T> {
        WeakTraced {
            data: Rc::downgrade(&self.data),
            object: self.object,
            shared: self.shared.clone(),
        }
    }
}

impl<T> Clone for Traced<T> {
    fn clone(&self) -> Self {
        Traced {
            data: Rc::clone(&self.data),
            object: self.object,
            shared: self.shared.clone(),
        }
    }
}

impl<T> Deref for Traced<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.data
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Traced<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.data.fmt(f)
    }
}

/// A [`Traced`] that does not keep its value alive.
pub struct WeakTraced<T> {
    data: Weak<T>,
    object: ObjectId,
    shared: Weak<Shared>,
}

impl<T> WeakTraced<T> {
    /// The value, unless it has been collected.
    pub fn upgrade(&self) -> Option<Traced<T>> {
        Some(Traced {
            data: self.data.upgrade()?,
            object: self.object,
            shared: self.shared.clone(),
        })
    }
}

impl<T> Clone for WeakTraced<T> {
    fn clone(&self) -> Self {
        WeakTraced {
            data: self.data.clone(),
            object: self.object,
            shared: self.shared.clone(),
        }
    }
}

impl<T> Trace for Traced<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if tracer.is_own(&self.shared) {
            tracer.0.datum(self.object);
        }
    }
}

impl Trace for ObjectRef {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        tracer.slot(&self.slot);
    }
}

impl Trace for SymbolRef {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        tracer.slot(&self.slot);
    }
}

impl Trace for CallableRef {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        self.0.trace(tracer);
    }
}

impl Trace for Value {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        match self {
            Value::Object(object) => object.trace(tracer),
            Value::Symbol(symbol) => symbol.trace(tracer),
            _ => {}
        }
    }

    fn clear(&mut self) {
        *self = Value::Undefined;
    }
}

/// Nothing while the cell is borrowed mutably: its values are roots then.
impl<T: Trace + ?Sized> Trace for RefCell<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if tracer.0.unlinks() {
            if let Ok(mut owned) = self.try_borrow_mut() {
                owned.clear();
            }
        } else if let Ok(owned) = self.try_borrow() {
            owned.trace(tracer);
        }
    }
}

impl<T: Trace> Trace for OnceCell<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if let Some(owned) = self.get() {
            owned.trace(tracer);
        }
    }
}

impl<T: Trace> Trace for Option<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if let Some(owned) = self {
            owned.trace(tracer);
        }
    }

    fn clear(&mut self) {
        *self = None;
    }
}

impl<T: Trace + ?Sized> Trace for Box<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        (**self).trace(tracer);
    }

    fn clear(&mut self) {
        (**self).clear();
    }
}

macro_rules! sequences {
    ($($type:ty),*) => {$(
        impl<T: Trace> Trace for $type {
            fn trace(&self, tracer: &mut Tracer<'_, '_>) {
                for owned in self {
                    owned.trace(tracer);
                }
            }

            fn clear(&mut self) {
                <$type>::clear(self);
            }
        }
    )*};
}

sequences!(Vec<T>, VecDeque<T>);

impl<T: Trace> Trace for [T] {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        for owned in self {
            owned.trace(tracer);
        }
    }

    fn clear(&mut self) {
        for owned in self {
            owned.clear();
        }
    }
}

impl<T: Trace, const N: usize> Trace for [T; N] {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        self.as_slice().trace(tracer);
    }

    fn clear(&mut self) {
        self.as_mut_slice().clear();
    }
}

/// The map's values; keys own nothing.
impl<K, V: Trace, S> Trace for HashMap<K, V, S> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        for owned in self.values() {
            owned.trace(tracer);
        }
    }

    fn clear(&mut self) {
        HashMap::clear(self);
    }
}

/// The map's values; keys own nothing.
impl<K, V: Trace> Trace for BTreeMap<K, V> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        for owned in self.values() {
            owned.trace(tracer);
        }
    }

    fn clear(&mut self) {
        BTreeMap::clear(self);
    }
}

impl<A: Trace, B: Trace> Trace for (A, B) {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        self.0.trace(tracer);
        self.1.trace(tracer);
    }

    fn clear(&mut self) {
        self.0.clear();
        self.1.clear();
    }
}

macro_rules! owns_nothing {
    ($($type:ty),*) => {$(
        impl Trace for $type {
            fn trace(&self, _: &mut Tracer<'_, '_>) {}
        }
    )*};
}

owns_nothing!(
    (),
    bool,
    char,
    u8,
    u16,
    u32,
    u64,
    usize,
    i8,
    i16,
    i32,
    i64,
    isize,
    f32,
    f64,
    str,
    String,
    crate::engine::value::JsString
);

impl<T: Copy> Trace for Cell<T> {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
}

/// Weak: it owns nothing.
impl<T> Trace for WeakTraced<T> {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
}
