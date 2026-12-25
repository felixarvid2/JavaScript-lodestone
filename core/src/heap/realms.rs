//! What the realms after the first keep alive.
//!
//! The first realm's objects are fixed roots. Those of a realm made later are
//! roots until the embedder releases it; from then on the realm lives while
//! something needs it: one of its functions, a job queued in it, or an entry
//! that has yet to return to it. After that its number is free for another.
//!
//! So it is with what the embedder rooted while the realm ran: until the
//! release each handle is a root, then the realm's handles live and die with
//! it. The embedder's data of a document and the document's functions refer to
//! each other, and neither keeps the other for ever.

use alloc::vec::Vec;

use super::Heap;
use crate::value::{ShapeId, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Life {
    Held,
    Released,
    /// Collected. Nothing of it is left.
    Dead,
}

pub(crate) struct RealmRoots {
    /// Its global object and intrinsics.
    values: Vec<Value>,
    /// As [`Heap::regexp_shapes`].
    shapes: Vec<ShapeId>,
    life: Life,
    marked: bool,
}

impl RealmRoots {
    pub(super) fn values(&self) -> &[Value] {
        &self.values
    }

    pub(super) fn shapes(&self) -> &[ShapeId] {
        &self.shapes
    }
}

/// Where the roots of a realm that is being created start.
#[derive(Clone, Copy)]
pub(crate) struct NewRealm {
    fixed: usize,
    shapes: usize,
}

impl Heap {
    pub(crate) fn begin_realm(&self) -> NewRealm {
        NewRealm {
            fixed: self.roots.fixed.len(),
            shapes: self.regexp_shapes.len(),
        }
    }

    /// Gives realm `number` what was made a root since `start`.
    pub(crate) fn finish_realm(&mut self, number: u32, start: NewRealm) {
        let roots = RealmRoots {
            values: self.roots.fixed.split_off(start.fixed),
            shapes: self.regexp_shapes.split_off(start.shapes),
            life: Life::Held,
            marked: false,
        };
        let index = number as usize - 1;
        if index == self.realm_roots.len() {
            self.realm_roots.push(roots);
        } else {
            self.realm_roots[index] = roots;
        }
    }

    /// Forgets what was made a root since `start`: the realm failed.
    pub(crate) fn abandon_realm(&mut self, start: NewRealm) {
        self.roots.fixed.truncate(start.fixed);
        self.regexp_shapes.truncate(start.shapes);
    }

    fn roots_of(&mut self, realm: u32) -> Option<&mut RealmRoots> {
        let roots = self.realm_roots.get_mut((realm as usize).checked_sub(1)?)?;
        // The number may be on its way to a realm that is being created.
        (roots.life != Life::Dead).then_some(roots)
    }

    /// Keeps `value` for as long as the running realm lives.
    pub(crate) fn add_realm_root(&mut self, value: Value) {
        match self.roots_of(self.realm) {
            Some(roots) => roots.values.push(value),
            None => {
                self.add_fixed_root(value);
            }
        }
    }

    pub(crate) fn add_realm_shape(&mut self, shape: ShapeId) {
        match self.roots_of(self.realm) {
            Some(roots) => roots.shapes.push(shape),
            None => self.regexp_shapes.push(shape),
        }
    }

    /// The realm no longer keeps itself alive. Not for the first one.
    pub(crate) fn release_realm(&mut self, realm: u32) {
        if let Some(roots) = self.roots_of(realm)
            && roots.life == Life::Held
        {
            roots.life = Life::Released;
            self.forget_closure_shapes();
        }
    }

    /// Whether the embedder let go of `realm`.
    #[inline]
    pub(super) fn is_released(&self, realm: u32) -> bool {
        realm != 0
            && self
                .realm_roots
                .get(realm as usize - 1)
                .is_some_and(|roots| roots.life == Life::Released)
    }

    pub(crate) fn realm_is_alive(&self, realm: u32) -> bool {
        match (realm as usize).checked_sub(1) {
            Some(index) => self
                .realm_roots
                .get(index)
                .is_some_and(|roots| roots.life != Life::Dead),
            None => true,
        }
    }

    /// [`NativeCx::script_realm`](crate::NativeCx::script_realm).
    pub fn script_realm(&self) -> Option<crate::RealmId> {
        let frame = self.vm.frames.last()?;
        Some(crate::RealmId(self.function_record(frame.function).realm))
    }

    /// How many numbers have been given, the first realm's included.
    pub(crate) fn realm_count(&self) -> u32 {
        self.realm_roots.len() as u32 + 1
    }

    /// The number of a realm that is gone.
    pub(crate) fn free_realm(&self) -> Option<u32> {
        let index = self
            .realm_roots
            .iter()
            .position(|roots| roots.life == Life::Dead)?;
        Some(index as u32 + 1)
    }

    /// The caches of shapes are roots, and a shape keeps the prototype and
    /// with it the realm.
    fn forget_closure_shapes(&mut self) {
        self.closure_shapes.fill(None);
        self.pending_closure_shapes.fill(None);
        self.arguments_shapes.fill(None);
    }

    /// Before the running realm changes.
    #[inline]
    pub(crate) fn leave_realm(&mut self) {
        if self
            .roots_of(self.realm)
            .is_some_and(|roots| roots.life != Life::Held)
        {
            self.forget_closure_shapes();
        }
    }

    pub(super) fn clear_realm_marks(&mut self) {
        for roots in &mut self.realm_roots {
            roots.marked = false;
        }
    }

    /// Marks the realms that are roots.
    pub(super) fn mark_root_realms(&mut self, stack: &mut Vec<Value>, shapes: &mut Vec<ShapeId>) {
        if self.realm_roots.is_empty() {
            return;
        }
        for index in 0..self.realm_roots.len() {
            if self.realm_roots[index].life == Life::Held {
                self.mark_realm(index as u32 + 1, stack, shapes);
            }
        }
        self.mark_realm(self.realm, stack, shapes);
        for position in 0..self.outer_realms.len() {
            self.mark_realm(self.outer_realms[position], stack, shapes);
        }
        let realms: Vec<u32> = self
            .jobs
            .realms()
            .chain(self.rejection_events.iter().map(|event| event.realm.0))
            .collect();
        for realm in realms {
            self.mark_realm(realm, stack, shapes);
        }
    }

    /// Something of `realm` is alive, so all of it is.
    #[inline]
    pub(super) fn mark_realm(
        &mut self,
        realm: u32,
        stack: &mut Vec<Value>,
        shapes: &mut Vec<ShapeId>,
    ) {
        if realm != 0 {
            self.mark_later_realm(realm, stack, shapes);
        }
    }

    fn mark_later_realm(&mut self, realm: u32, stack: &mut Vec<Value>, shapes: &mut Vec<ShapeId>) {
        // While it is created its objects are fixed roots.
        let Some(roots) = self.realm_roots.get_mut(realm as usize - 1) else {
            return;
        };
        if roots.marked || roots.life == Life::Dead {
            return;
        }
        roots.marked = true;
        let released = roots.life == Life::Released;
        stack.extend_from_slice(&roots.values);
        shapes.extend_from_slice(&roots.shapes);
        let modules = self.modules.iter().filter(|&&(of, _)| of == realm);
        stack.extend(modules.map(|&(_, module)| module));
        if released {
            self.push_realm_hosts(realm, stack);
        }
    }

    /// After marking: buries the realms nothing needs any more.
    pub(super) fn bury_realms(&mut self) {
        let mut buried = false;
        for index in 0..self.realm_roots.len() {
            let roots = &mut self.realm_roots[index];
            if !roots.marked && roots.life == Life::Released {
                roots.life = Life::Dead;
                roots.values = Vec::new();
                roots.shapes = Vec::new();
                buried = true;
                self.handles()
                    .bury(index as u32 + 1, |value| self.value_marked(value));
            }
        }
        if buried {
            let mut modules = core::mem::take(&mut self.modules);
            modules.retain(|&(realm, _)| self.realm_is_alive(realm));
            self.modules = modules;
        }
    }

    pub(super) fn realm_storage_bytes(&self) -> usize {
        use super::report::storage;
        let each = |roots: &RealmRoots| storage(&roots.values) + storage(&roots.shapes);
        storage(&self.realm_roots) + self.realm_roots.iter().map(each).sum::<usize>()
    }
}
