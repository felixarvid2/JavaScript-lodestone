//! Host data the collector follows.
//!
//! An embedder's value attached to a host object may own handles, and other
//! host data through `Rc`s. As roots they would keep a cycle
//! through the host object alive for ever: a DOM node's listener list holds a
//! closure that holds the node. A *traced* datum names what it owns, and the
//! collector counts: a handle all of whose owners are traced data is no root,
//! only an edge from them; a datum with an owner elsewhere (a Rust local, a
//! table the embedder keeps) is a root itself.
//!
//! A datum that cannot name an owner now, as a `RefCell` borrowed mutably
//! while a collection runs, says nothing. The count then comes out short and
//! the handle stays a root: an omission leaks until the next collection, it
//! never frees too early. Naming the same owner twice would, so an
//! implementation visits each field once.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::any::Any;
use core::cell::Cell;
use core::mem;

use super::handle::{HandleTable, Rooted};
use super::object::{Internal, InternalData, InternalTag, ObjectKind, flags};
use super::{Heap, HeapError};
use crate::value::{ObjectId, Value};

/// Names every reference `data` owns, once each.
pub type TraceFn = fn(data: &dyn Any, tracer: &mut HostTracer<'_>);

/// A datum and how to trace it ([`InternalData::Traced`]).
#[derive(Clone)]
pub struct TracedData {
    pub data: Rc<dyn Any>,
    pub(super) trace: TraceFn,
    /// The owners among traced data that this collection has met.
    pub(super) visits: Cell<u32>,
    /// What the object was made with ([`Heap::host_object_changed`]).
    prototype: Option<ObjectId>,
    /// The realm that ran when it was made.
    realm: u32,
    /// A weak collection, a `WeakRef` or a registry has had the object.
    held_weakly: Cell<bool>,
}

impl core::fmt::Debug for TracedData {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("TracedData")
    }
}

impl TracedData {
    /// Whether something other than the heap and the traced data met so far
    /// owns the datum.
    fn owned_elsewhere(&self) -> bool {
        Rc::strong_count(&self.data) > 1 + self.visits.get() as usize
    }
}

/// What a [`TraceFn`] reports to.
pub struct HostTracer<'a> {
    heap: &'a Heap,
    pass: Pass<'a>,
}

enum Pass<'a> {
    /// The visits per handle slot, before marking.
    Count(&'a mut Vec<u32>),
    /// The marker's work list.
    Mark(&'a mut Vec<Value>),
    /// The datum is dead and other dead data own it, or the heap goes.
    Unlink,
}

impl HostTracer<'_> {
    /// Whether the datum is to drop what it owns instead of naming it: it is
    /// dead, but in a ring of `Rc`s, which none of them leaves on its own. Or
    /// the heap is being dropped, with every object in it.
    pub fn unlinks(&self) -> bool {
        matches!(self.pass, Pass::Unlink)
    }

    /// Whether the collection counts owners, before it marks: an owner that
    /// data share outside the heap is an edge only once all its owners were
    /// met.
    pub fn counts(&self) -> bool {
        matches!(self.pass, Pass::Count(_))
    }

    /// A number of its own for this marking, from 1.
    pub fn collection(&self) -> u64 {
        self.heap.gc.markings
    }

    /// The datum owns `rooted`. A value of another heap is not followed:
    /// it stays a root there.
    pub fn rooted(&mut self, rooted: &Rooted) {
        let handles = self.heap.handles();
        if !rooted.belongs_to(handles) {
            return;
        }
        match &mut self.pass {
            Pass::Count(visits) => {
                let slot = &mut visits[rooted.slot() as usize];
                if *slot != EDGE {
                    *slot += 1;
                    if *slot >= handles.owners(rooted.slot()) {
                        *slot = EDGE;
                    }
                }
            }
            Pass::Mark(stack) => {
                if rooted.value().is_heap() {
                    stack.push(rooted.value());
                }
            }
            Pass::Unlink => {}
        }
    }

    /// The table that names the heap ([`Rooted::belongs_to`]).
    pub fn handles(&self) -> &Rc<HandleTable> {
        self.heap.handles()
    }

    /// Whether script could tell the host object of `rooted` from a new one
    /// with the same data ([`Heap::host_object_changed`]). `false` for a
    /// value of another heap.
    pub fn changed(&self, rooted: &Rooted) -> bool {
        rooted.belongs_to(self.heap.handles())
            && rooted
                .value()
                .as_object()
                .is_some_and(|object| self.heap.host_object_changed(object))
    }

    /// The datum leads to `rooted` without owning it, as a tree of the
    /// embedder leads to the objects that stand for its nodes. No count
    /// changes; while marking, the value stays alive with the datum.
    pub fn reaches(&mut self, rooted: &Rooted) {
        if let Pass::Mark(stack) = &mut self.pass
            && rooted.belongs_to(self.heap.handles())
            && rooted.value().is_heap()
        {
            stack.push(rooted.value());
        }
    }

    /// The datum owns a reference (an `Rc`) to the traced datum of `object`.
    pub fn datum(&mut self, object: ObjectId) {
        match &mut self.pass {
            Pass::Count(_) => {
                if let InternalData::Traced(datum) = &self.heap.internal(object).data {
                    datum.visits.set(datum.visits.get() + 1);
                }
            }
            Pass::Mark(stack) => stack.push(Value::object(object)),
            Pass::Unlink => {}
        }
    }
}

/// The count of a handle that only traced data owns.
const EDGE: u32 = u32::MAX;

impl Heap {
    /// An object of `prototype` that holds `data`, traced by `trace`.
    pub fn alloc_traced(
        &mut self,
        prototype: Option<ObjectId>,
        data: Rc<dyn Any>,
        trace: TraceFn,
    ) -> Result<ObjectId, HeapError> {
        let datum = TracedData {
            data,
            trace,
            visits: Cell::new(0),
            prototype,
            realm: self.realm,
            held_weakly: Cell::new(false),
        };
        let object = self.alloc_internal(
            ObjectKind::Builtin,
            InternalTag::HostData,
            prototype,
            4,
            &[],
            InternalData::Traced(datum),
            0,
        )?;
        self.traced_hosts.push(object);
        Ok(object)
    }

    /// Whether script has left something on a traced host object that a new
    /// object with the same data would lack: a property, a private name,
    /// another prototype, a bar to extensions, or a place in a weak
    /// collection. An embedder that makes objects on demand may let the
    /// others go and make them again.
    pub fn host_object_changed(&self, object: ObjectId) -> bool {
        let header = self.header(object);
        if !header.kind.has_internal() {
            return false;
        }
        let InternalData::Traced(datum) = &self.internal(object).data else {
            return false;
        };
        let shape = self.shape(header.shape);
        datum.held_weakly.get()
            || shape.count > 0
            || shape.is_dictionary()
            || shape.prototype != datum.prototype
            || !header.has(flags::EXTENSIBLE)
            || header.elements().len > 0
    }

    /// Notes that something will refer to `value` weakly.
    pub(crate) fn note_held_weakly(&self, value: Value) {
        if let Some(object) = value.as_object()
            && self.header(object).kind.has_internal()
            && let InternalData::Traced(datum) = &self.internal(object).data
        {
            datum.held_weakly.set(true);
        }
    }

    /// Pushes the roots among the handles and the traced data: all handles,
    /// except those that only traced data owns, and each datum that something
    /// else owns.
    pub(super) fn push_host_roots(&mut self, stack: &mut Vec<Value>) {
        self.gc.markings += 1;
        if self.traced_hosts.is_empty() {
            self.gc.handle_visits.clear();
            self.handles().each(|slot, value| {
                if !self.is_released(self.handles().realm_of(slot)) {
                    stack.push(value);
                }
            });
            return;
        }
        let mut visits = mem::take(&mut self.gc.handle_visits);
        visits.clear();
        visits.resize(self.handles().slot_count(), 0);
        for &object in &self.traced_hosts {
            if let InternalData::Traced(datum) = &self.internal(object).data {
                datum.visits.set(0);
            }
        }
        let mut tracer = HostTracer {
            heap: self,
            pass: Pass::Count(&mut visits),
        };
        for &object in &self.traced_hosts {
            if let InternalData::Traced(datum) = &self.internal(object).data {
                (datum.trace)(&*datum.data, &mut tracer);
            }
        }
        self.handles().each(|slot, value| {
            if visits[slot] != EDGE && !self.is_released(self.handles().realm_of(slot)) {
                stack.push(value);
            }
        });
        stack.extend(self.traced_hosts.iter().filter_map(
            |&object| match &self.internal(object).data {
                InternalData::Traced(datum)
                    if datum.owned_elsewhere() && !self.is_released(datum.realm) =>
                {
                    Some(Value::object(object))
                }
                _ => None,
            },
        ));
        self.gc.handle_visits = visits;
    }

    /// What [`Self::push_host_roots`] left out: the roots made while `realm`,
    /// released since, ran. They live as long as it does.
    pub(super) fn push_realm_hosts(&self, realm: u32, stack: &mut Vec<Value>) {
        let visits = &self.gc.handle_visits;
        self.handles().each_of(realm, |slot, value| {
            if visits.get(slot) != Some(&EDGE) {
                stack.push(value);
            }
        });
        stack.extend(self.traced_hosts.iter().filter_map(
            |&object| match &self.internal(object).data {
                InternalData::Traced(datum) if datum.realm == realm && datum.owned_elsewhere() => {
                    Some(Value::object(object))
                }
                _ => None,
            },
        ));
    }

    /// Pushes what the datum of a marked host object owns.
    pub(super) fn push_host_edges(&self, internal: &Internal, stack: &mut Vec<Value>) {
        if let InternalData::Traced(datum) = &internal.data {
            let mut tracer = HostTracer {
                heap: self,
                pass: Pass::Mark(stack),
            };
            (datum.trace)(&*datum.data, &mut tracer);
        }
    }

    /// Before the sweep: forgets the dead host objects, breaks the rings
    /// among their data, and clears the handles to dead values. Those belong to data about to drop, whose
    /// handles are released only when the running entry ends.
    pub(super) fn clear_dead_hosts(&mut self) {
        let visits = &self.gc.handle_visits;
        if !visits.is_empty() {
            self.handles()
                .clear(|slot, value| visits[slot] == EDGE && !self.value_marked(value));
        }
        for &object in &self.traced_hosts {
            if !self.objects.is_marked(object.0)
                && let InternalData::Traced(datum) = &self.internal(object).data
                && datum.visits.get() > 0
            {
                let mut tracer = HostTracer {
                    heap: self,
                    pass: Pass::Unlink,
                };
                (datum.trace)(&*datum.data, &mut tracer);
            }
        }
        let objects = &self.objects;
        self.traced_hosts
            .retain(|object| objects.is_marked(object.0));
    }
}

/// No collection follows the last one, so the data of the objects that were
/// still reachable would stay in their rings for good.
impl Drop for Heap {
    fn drop(&mut self) {
        for object in mem::take(&mut self.traced_hosts) {
            if let InternalData::Traced(datum) = &self.internal(object).data {
                let mut tracer = HostTracer {
                    heap: self,
                    pass: Pass::Unlink,
                };
                (datum.trace)(&*datum.data, &mut tracer);
            }
        }
    }
}
