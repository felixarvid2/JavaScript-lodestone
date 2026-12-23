//! `boa_gc`'s API over the engine's host tracing (`core/src/heap/host.rs`).
//!
//! The engine's collector owns the JavaScript heap; a [`Gc`] is an `Rc` it
//! can see through. Data in host objects name what they own ([`Trace`]), and
//! each collection counts those owners. What only traced data own is an edge
//! and dies with them; anything a Rust local, a table or a field that is not
//! traced also owns is a root. So nothing here can dangle: a field left out
//! of a trace is a leak at worst.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, LinkedList, VecDeque};
use std::marker::PhantomData;
use std::ops::Deref;
use std::rc::{Rc, Weak};

pub use boa_macros::{Finalize, Trace};
use oxide_core::heap::host::HostTracer;

/// What a collection reports a value's owners to.
pub struct Tracer<'a, 'h>(&'a mut HostTracer<'h>);

impl<'a, 'h> Tracer<'a, 'h> {
    pub fn new(host: &'a mut HostTracer<'h>) -> Self {
        Tracer(host)
    }

    /// The number of the marking that runs, or nothing while the owners are
    /// counted: what a datum leads to without owning it is only named when
    /// marking.
    pub fn marking(&self) -> Option<u64> {
        (!self.0.counts()).then(|| self.0.collection())
    }

    /// The engine's side, for the values `boa_engine` defines.
    pub fn host(&mut self) -> &mut HostTracer<'h> {
        self.0
    }
}

/// Runs before the collector drops a value.
pub trait Finalize {
    fn finalize(&self) {}
}

/// Names the garbage-collected values `self` owns, once each.
pub trait Trace: Finalize {
    fn trace(&self, tracer: &mut Tracer<'_, '_>);

    /// Runs [`Finalize::finalize`] of `self` and of what it holds.
    fn run_finalizer(&self);
}

/// How often a collection has met an allocation that data share outside the
/// heap, and whether it has marked it.
#[derive(Default)]
pub struct Visits {
    counted: Cell<(u64, u32)>,
    marked: Cell<u64>,
}

impl Visits {
    /// Records one owner of an allocation with `owners` owners. `true` when
    /// its contents are to be traced now: when counting, once every owner
    /// was met; when marking, the first time.
    pub fn enter(&self, tracer: &Tracer<'_, '_>, owners: usize) -> bool {
        let collection = tracer.0.collection();
        if tracer.0.counts() {
            let (last, met) = self.counted.get();
            let met = if last == collection { met + 1 } else { 1 };
            self.counted.set((collection, met));
            met as usize == owners
        } else {
            self.marked.replace(collection) != collection
        }
    }
}

struct GcBox<T: Trace> {
    value: T,
    visits: Visits,
}

impl<T: Trace> Drop for GcBox<T> {
    fn drop(&mut self) {
        self.value.run_finalizer();
    }
}

/// A shared value the collector sees through.
pub struct Gc<T: Trace + 'static>(Rc<GcBox<T>>);

impl<T: Trace> Gc<T> {
    pub fn new(value: T) -> Self {
        Gc(Rc::new(GcBox {
            value,
            visits: Visits::default(),
        }))
    }

    pub fn ptr_eq(this: &Self, other: &Self) -> bool {
        Rc::ptr_eq(&this.0, &other.0)
    }
}

impl<T: Trace> Clone for Gc<T> {
    fn clone(&self) -> Self {
        Gc(Rc::clone(&self.0))
    }
}

impl<T: Trace> Deref for Gc<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0.value
    }
}

impl<T: Trace> AsRef<T> for Gc<T> {
    fn as_ref(&self) -> &T {
        self
    }
}

impl<T: Trace + Default> Default for Gc<T> {
    fn default() -> Self {
        Gc::new(T::default())
    }
}

impl<T: Trace + std::fmt::Debug> std::fmt::Debug for Gc<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.value.fmt(f)
    }
}

impl<T: Trace> Finalize for Gc<T> {}

impl<T: Trace> Trace for Gc<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if self.0.visits.enter(tracer, Rc::strong_count(&self.0)) {
            self.0.value.trace(tracer);
        }
    }

    // The allocation runs it when its last owner goes.
    fn run_finalizer(&self) {}
}

/// A [`Gc`] that does not keep its value.
pub struct WeakGc<T: Trace + 'static>(Weak<GcBox<T>>);

impl<T: Trace> WeakGc<T> {
    pub fn new(value: &Gc<T>) -> Self {
        WeakGc(Rc::downgrade(&value.0))
    }

    pub fn upgrade(&self) -> Option<Gc<T>> {
        self.0.upgrade().map(Gc)
    }

    pub fn is_upgradable(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl<T: Trace> Clone for WeakGc<T> {
    fn clone(&self) -> Self {
        WeakGc(Weak::clone(&self.0))
    }
}

impl<T: Trace> PartialEq for WeakGc<T> {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

impl<T: Trace> std::fmt::Debug for WeakGc<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeakGc")
    }
}

impl<T: Trace> Finalize for WeakGc<T> {}

impl<T: Trace> Trace for WeakGc<T> {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}

    fn run_finalizer(&self) {}
}

/// A cell the collector sees through while nothing borrows it mutably.
pub type GcRefCell<T> = RefCell<T>;
pub type GcRef<'a, T> = std::cell::Ref<'a, T>;
pub type GcRefMut<'a, T> = std::cell::RefMut<'a, T>;

macro_rules! leaves {
    ($($type:ty),* $(,)?) => {$(
        impl Finalize for $type {}
        impl Trace for $type {
            fn trace(&self, _: &mut Tracer<'_, '_>) {}
            fn run_finalizer(&self) {}
        }
    )*};
}

leaves!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    f32,
    f64,
    String,
    str,
    Rc<str>,
    std::path::Path,
    std::path::PathBuf,
    std::any::TypeId,
    std::time::Duration,
    std::time::Instant,
    std::num::NonZeroU32,
    std::num::NonZeroU64,
    std::num::NonZeroUsize,
);

impl<T: ?Sized> Finalize for &'static T {}

impl<T: ?Sized> Trace for &'static T {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
    fn run_finalizer(&self) {}
}

impl<T: ?Sized> Finalize for PhantomData<T> {}

impl<T: ?Sized> Trace for PhantomData<T> {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
    fn run_finalizer(&self) {}
}

/// Containers that hold `Trace` values, given how to visit each.
macro_rules! containers {
    ($($type:ty [$($generic:tt)*] |$self:ident, $each:ident| $body:expr;)*) => {$(
        impl<$($generic)*> Finalize for $type {}
        impl<$($generic)*> Trace for $type {
            fn trace(&$self, tracer: &mut Tracer<'_, '_>) {
                let mut $each = |value: &dyn Trace| value.trace(tracer);
                $body
            }

            fn run_finalizer(&$self) {
                Finalize::finalize($self);
                let $each = |value: &dyn Trace| value.run_finalizer();
                $body
            }
        }
    )*};
}

containers! {
    Option<T> [T: Trace] |self, each| if let Some(value) = self { each(value) };
    Vec<T> [T: Trace] |self, each| self.iter().for_each(|value| each(value));
    Box<[T]> [T: Trace] |self, each| self.iter().for_each(|value| each(value));
    VecDeque<T> [T: Trace] |self, each| self.iter().for_each(|value| each(value));
    LinkedList<T> [T: Trace] |self, each| self.iter().for_each(|value| each(value));
    BinaryHeap<T> [T: Trace + Ord] |self, each| self.iter().for_each(|value| each(value));
    BTreeSet<T> [T: Trace] |self, each| self.iter().for_each(|value| each(value));
    HashSet<T, S> [T: Trace, S] |self, each| self.iter().for_each(|value| each(value));
    BTreeMap<K, V> [K: Trace, V: Trace] |self, each| for (key, value) in self {
        each(key);
        each(value);
    };
    HashMap<K, V, S> [K: Trace, V: Trace, S] |self, each| for (key, value) in self {
        each(key);
        each(value);
    };
    [T; N] [T: Trace, const N: usize] |self, each| self.iter().for_each(|value| each(value));
    OnceCell<T> [T: Trace] |self, each| if let Some(value) = self.get() { each(value) };
    // One borrowed mutably says nothing: what it holds stays a root until
    // the next collection.
    RefCell<T> [T: Trace] |self, each| if let Ok(value) = self.try_borrow() { each(&*value) };
}

impl<T: Copy + Trace> Finalize for Cell<T> {}

impl<T: Copy + Trace> Trace for Cell<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        self.get().trace(tracer);
    }

    fn run_finalizer(&self) {
        self.get().run_finalizer();
    }
}

impl<T: Trace + ?Sized> Finalize for Box<T> {
    fn finalize(&self) {
        (**self).finalize();
    }
}

impl<T: Trace + ?Sized> Trace for Box<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        (**self).trace(tracer);
    }

    fn run_finalizer(&self) {
        (**self).run_finalizer();
    }
}

macro_rules! tuples {
    ($(($($name:ident)*))*) => {$(
        impl<$($name: Trace),*> Finalize for ($($name,)*) {}
        impl<$($name: Trace),*> Trace for ($($name,)*) {
            #[allow(non_snake_case)]
            fn trace(&self, tracer: &mut Tracer<'_, '_>) {
                let ($($name,)*) = self;
                $($name.trace(tracer);)*
            }

            #[allow(non_snake_case)]
            fn run_finalizer(&self) {
                let ($($name,)*) = self;
                $($name.run_finalizer();)*
            }
        }
    )*};
}

tuples! { (A) (A B) (A B C) (A B C D) (A B C D E) (A B C D E F) }

macro_rules! functions {
    ($(($($name:ident)*))*) => {$(
        impl<R, $($name),*> Finalize for fn($($name),*) -> R {}
        impl<R, $($name),*> Trace for fn($($name),*) -> R {
            fn trace(&self, _: &mut Tracer<'_, '_>) {}
            fn run_finalizer(&self) {}
        }
    )*};
}

functions! { () (A) (A B) (A B C) }
