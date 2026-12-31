//! Shapes: the transition tree, dictionary mode and prototype validity cells.
//!
//! A transition shape describes one property added on top of its parent; the
//! tree has one root per `(prototype, kind)`. Lookup walks `parent` for eight
//! properties or fewer and otherwise uses a table built on first lookup.
//! Transition shapes are immutable and shared; reconfiguring a property or
//! changing the prototype replays the object's keys from another root, so the
//! slots keep their positions.
//!
//! Dictionary mode gives an object an unshared shape with its own hash table
//! and insertion-ordered entry list. It is entered on deletion, past
//! [`DICTIONARY_THRESHOLD`] properties, and always for the global object.
//! An inline cache may hold a slot of such a shape, or that a key is absent
//! from it; the dictionary notes which, and an edit that would make the
//! entry wrong moves the dictionary to a shape of a new id
//! ([`Heap::note_cached`]).
//!
//! Only guarded prototype chains need `PrototypeInfo` records, with a
//! validity cell and the list of guarded objects that inherit from it. Any
//! change to a prototype object clears its cell and, through the dependents
//! lists, every cell downstream. A shape caches its prototype's cell; the
//! prototype IC records `(holder, slot, cell)` and tests one boolean.

use alloc::{boxed::Box, vec, vec::Vec};
use core::cell::OnceCell;
use core::fmt;
use core::mem::size_of_val;

use crate::builtins::Native;
use crate::heap::arena::Record;
use crate::heap::atom::{KeyKind, PropertyKey};
use crate::heap::growth::{Growth, MapGrowth};
use crate::heap::hash::FxHashMap;
use crate::heap::object::{NONE, ObjectKind, flags};
use crate::heap::values::{Range, ValueHeap};
use crate::heap::{Heap, HeapError, Need};
use crate::value::{ObjectId, ShapeId, ValidityCellId, Value};

/// Past this many properties a transition shape builds a lookup table.
pub const TABLE_THRESHOLD: u32 = 8;
/// Adding a property beyond this count moves the object to dictionary mode.
pub const DICTIONARY_THRESHOLD: u32 = 64;
/// The always-valid cell of shapes without a prototype.
pub const STATIC_CELL: ValidityCellId = ValidityCellId(0);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PropertyFlags(u8);

impl PropertyFlags {
    pub const WRITABLE: u8 = 1 << 0;
    pub const ENUMERABLE: u8 = 1 << 1;
    pub const CONFIGURABLE: u8 = 1 << 2;
    pub const ACCESSOR: u8 = 1 << 3;
    /// A pending closure property or a deferred builtin method. The key and
    /// attributes are present, but the value must be materialized before a
    /// read or a cache fill.
    pub const AUTOINIT: u8 = 1 << 4;
    /// Writable, enumerable, configurable data property.
    pub const DEFAULT: PropertyFlags = PropertyFlags::data(true, true, true);

    pub const fn data(writable: bool, enumerable: bool, configurable: bool) -> Self {
        PropertyFlags(
            (writable as u8 * Self::WRITABLE)
                | (enumerable as u8 * Self::ENUMERABLE)
                | (configurable as u8 * Self::CONFIGURABLE),
        )
    }

    pub const fn accessor(enumerable: bool, configurable: bool) -> Self {
        PropertyFlags(
            Self::ACCESSOR
                | (enumerable as u8 * Self::ENUMERABLE)
                | (configurable as u8 * Self::CONFIGURABLE),
        )
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    pub const fn with(self, flag: u8) -> Self {
        PropertyFlags(self.0 | flag)
    }

    /// The slots a property with these flags occupies: two for an accessor
    /// (getter, then setter), one for a data property.
    pub const fn width(self) -> u32 {
        if self.has(Self::ACCESSOR) { 2 } else { 1 }
    }
}

impl fmt::Debug for PropertyFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let flag = |bit, name| if self.has(bit) { name } else { "-" };
        write!(
            f,
            "{}{}{}{}{}",
            flag(Self::AUTOINIT, "i"),
            flag(Self::ACCESSOR, "a"),
            flag(Self::WRITABLE, "w"),
            flag(Self::ENUMERABLE, "e"),
            flag(Self::CONFIGURABLE, "c")
        )
    }
}

/// Most non-leaf shapes have a single child. Keep that edge in the
/// shape, allocate four slots on branching and use a map beyond that.
/// Entries are weak: the collector drops those whose child died.
#[derive(Default)]
pub enum Transitions {
    #[default]
    None,
    One(PropertyKey, PropertyFlags, ShapeId),
    Small(u8, Box<[Transition; SMALL_TRANSITIONS]>),
    Map(Box<FxHashMap<(PropertyKey, PropertyFlags), ShapeId>>),
}

type Transition = (PropertyKey, PropertyFlags, ShapeId);
const SMALL_TRANSITIONS: usize = 4;

impl Transitions {
    #[inline]
    pub fn find(&self, key: PropertyKey, flags: PropertyFlags) -> Option<ShapeId> {
        match self {
            Transitions::None => None,
            Transitions::One(k, f, child) => (*k == key && *f == flags).then_some(*child),
            Transitions::Small(len, entries) => entries[..*len as usize]
                .iter()
                .find(|(entry_key, entry_flags, _)| *entry_key == key && *entry_flags == flags)
                .map(|entry| entry.2),
            Transitions::Map(map) => map.get(&(key, flags)).copied(),
        }
    }

    pub(crate) fn owned_bytes(&self) -> usize {
        match self {
            Self::None | Self::One(..) => 0,
            Self::Small(_, entries) => size_of_val(&**entries),
            Self::Map(map) => size_of_val(&**map) + map.allocation_size(),
        }
    }

    /// Outgoing edges are weak hints. When there is no room to cache
    /// another one the child still describes the object completely.
    fn insert(&mut self, key: PropertyKey, flags: PropertyFlags, child: ShapeId, room: usize) {
        let entry = (key, flags, child);
        match self {
            Self::None => *self = Self::One(key, flags, child),
            Self::One(k, f, first) => {
                if size_of::<[Transition; SMALL_TRANSITIONS]>() <= room {
                    let mut entries = Box::new([entry; SMALL_TRANSITIONS]);
                    entries[0] = (*k, *f, *first);
                    *self = Self::Small(2, entries);
                }
            }
            Self::Small(len, entries) if (*len as usize) < SMALL_TRANSITIONS => {
                entries[*len as usize] = entry;
                *len += 1;
            }
            Self::Small(_, entries) => {
                let mut map = FxHashMap::default();
                if map.try_reserve(entries.len() + 1).is_err()
                    || size_of_val(&map) + map.allocation_size()
                        > room.saturating_add(size_of_val(&**entries))
                {
                    return;
                }
                map.extend(entries.iter().map(|&(k, f, c)| ((k, f), c)));
                map.insert((key, flags), child);
                *self = Self::Map(Box::new(map));
            }
            Self::Map(map) => {
                if let Ok(growth) = MapGrowth::for_insert(map)
                    && growth.bytes <= room
                {
                    growth.apply(map);
                    map.insert((key, flags), child);
                }
            }
        }
    }

    pub fn retain(&mut self, mut keep: impl FnMut(ShapeId) -> bool) {
        match self {
            Transitions::None => {}
            Transitions::One(_, _, child) => {
                if !keep(*child) {
                    *self = Self::None;
                }
            }
            Transitions::Small(len, entries) => {
                let mut live = 0;
                for index in 0..*len as usize {
                    if keep(entries[index].2) {
                        entries[live] = entries[index];
                        live += 1;
                    }
                }
                if live == 0 {
                    *self = Self::None;
                } else if live == 1 {
                    let (key, flags, child) = entries[0];
                    *self = Self::One(key, flags, child);
                } else {
                    *len = live as u8;
                }
            }
            Transitions::Map(map) => {
                map.retain(|_, child| keep(*child));
                if map.len() <= 1 {
                    *self = match map.iter().next() {
                        Some((&(key, flags), &child)) => Self::One(key, flags, child),
                        None => Self::None,
                    };
                }
            }
        }
    }

    /// The child shapes.
    pub fn children(&self) -> impl Iterator<Item = ShapeId> + '_ {
        let (one, entries, map) = match self {
            Transitions::None => (None, &[][..], None),
            Transitions::One(_, _, child) => (Some(*child), &[][..], None),
            Transitions::Small(len, entries) => (None, &entries[..*len as usize], None),
            Transitions::Map(map) => (None, &[][..], Some(map)),
        };
        let mapped = map.into_iter().flat_map(|map| map.values().copied());
        one.into_iter()
            .chain(entries.iter().map(|entry| entry.2))
            .chain(mapped)
    }

    pub fn len(&self) -> usize {
        match self {
            Transitions::None => 0,
            Transitions::One(..) => 1,
            Transitions::Small(len, _) => *len as usize,
            Transitions::Map(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DictEntry {
    pub key: PropertyKey,
    pub flags: PropertyFlags,
    /// The value slot, or [`NONE`] for a deleted entry.
    pub slot: u32,
    /// Deferred builtin identifier. Lives in the padding beside the flags
    /// so separate runs of methods can share the same dictionary.
    method: Option<Native>,
}

const _: () = assert!(size_of::<DictEntry>() == 12);

impl DictEntry {
    /// An ordinary entry without a deferred builtin method.
    pub const fn new(key: PropertyKey, flags: PropertyFlags, slot: u32) -> Self {
        Self {
            key,
            flags,
            slot,
            method: None,
        }
    }
}

/// What an inline cache entry relies on in a dictionary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cached {
    /// The slot and the flags of an own property.
    Own = 1,
    /// That a key is absent, and the prototype.
    Absent = 2,
}

/// The shapes a dictionary moves through before its object goes uncached:
/// an object used as a map would otherwise take one per edit.
const MAX_RENEWALS: u8 = 200;

/// The unshared table of a dictionary-mode object.
#[derive(Default)]
pub struct Dictionary {
    map: FxHashMap<PropertyKey, u32>,
    entries: Vec<DictEntry>,
    /// Vacant slots form a stack of immediate indices terminated by EMPTY.
    /// Deleting a key never needs a separate allocation for a free list.
    free_head: Option<u32>,
    next_slot: u32,
    /// The [`Cached`] bits of the entries made for the current shape.
    cached: u8,
    renewals: u8,
}

enum DictionaryEdit {
    Insert(PropertyFlags),
    /// Additional one-slot data properties.
    Batch(usize),
    Remove,
    Reslot(PropertyFlags),
}

impl Dictionary {
    fn from_entries(
        entries: Vec<(PropertyKey, PropertyFlags, u32)>,
        edit: &DictionaryEdit,
    ) -> Result<Self, HeapError> {
        let mut dictionary = Dictionary::default();
        let additional = match edit {
            DictionaryEdit::Insert(_) => 1,
            DictionaryEdit::Batch(count) => *count,
            _ => 0,
        };
        let capacity = entries.len() + additional;
        dictionary
            .map
            .try_reserve(capacity)
            .map_err(|_| HeapError::OutOfMemory)?;
        dictionary
            .entries
            .try_reserve_exact(capacity)
            .map_err(|_| HeapError::OutOfMemory)?;
        for (key, flags, slot) in entries {
            dictionary.map.insert(key, dictionary.entries.len() as u32);
            dictionary.entries.push(DictEntry::new(key, flags, slot));
            dictionary.next_slot = dictionary.next_slot.max(slot + flags.width());
        }
        Ok(dictionary)
    }

    fn owned_bytes(&self) -> usize {
        size_of::<Self>()
            + self.map.allocation_size()
            + self.entries.capacity() * size_of::<DictEntry>()
    }

    #[inline]
    pub fn find(&self, key: PropertyKey) -> Option<(u32, PropertyFlags)> {
        let entry = &self.entries[*self.map.get(&key)? as usize];
        Some((entry.slot, entry.flags))
    }

    /// The slot the next insertion with `flags` will use. An accessor takes
    /// two fresh slots; a data property reuses a freed one first.
    fn next_slot(&self, flags: PropertyFlags) -> u32 {
        match self.free_head {
            Some(slot) if flags.width() == 1 => slot,
            _ => self.next_slot,
        }
    }

    fn release_slot(&mut self, values: &mut ValueHeap, slots: Range, slot: u32) {
        let next = self.free_head.replace(slot);
        values.set(
            slots,
            slot,
            next.map_or(Value::EMPTY, |index| Value::int32(index as i32)),
        );
    }

    fn insert(
        &mut self,
        key: PropertyKey,
        flags: PropertyFlags,
        values: &ValueHeap,
        slots: Range,
    ) -> u32 {
        let slot = self.next_slot(flags);
        if slot == self.next_slot {
            self.next_slot += flags.width();
        } else {
            let link = values.get(slots, slot);
            debug_assert!(link.is_empty() || link.as_int32().is_some());
            self.free_head = link.as_int32().map(|index| index as u32);
        }
        self.map.insert(key, self.entries.len() as u32);
        self.entries.push(DictEntry::new(key, flags, slot));
        slot
    }

    fn remove(&mut self, key: PropertyKey) -> Option<u32> {
        let index = self.map.remove(&key)?;
        let entry = &mut self.entries[index as usize];
        let slot = entry.slot;
        entry.slot = NONE;
        if self.entries.len() > 16 && self.entries.len() > 2 * self.map.len() {
            self.entries.retain(|entry| entry.slot != NONE);
            for (index, entry) in self.entries.iter().enumerate() {
                *self.map.get_mut(&entry.key).expect("live key") = index as u32;
            }
        }
        Some(slot)
    }

    /// Gives `key` new flags of a different width, keeping its place in the
    /// entry order: its old slots are freed and new ones taken. Returns the
    /// new slot.
    fn reslot(&mut self, key: PropertyKey, flags: PropertyFlags) -> Option<u32> {
        let index = *self.map.get(&key)? as usize;
        let old = self.entries[index];
        let slot = if flags.width() == 1 {
            old.slot + 1
        } else {
            self.next_slot += flags.width();
            self.next_slot - flags.width()
        };
        self.entries[index] = DictEntry::new(key, flags, slot);
        Some(slot)
    }

    fn set_flags(&mut self, key: PropertyKey, flags: PropertyFlags) -> bool {
        match self.map.get(&key) {
            Some(&index) => {
                let entry = &mut self.entries[index as usize];
                entry.flags = flags;
                if !flags.has(PropertyFlags::AUTOINIT) {
                    entry.method = None;
                }
                true
            }
            None => false,
        }
    }

    /// Live entries in insertion order.
    pub fn entries(&self) -> impl Iterator<Item = &DictEntry> {
        self.entries.iter().filter(|entry| entry.slot != NONE)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Moves the present keys of `front` to the start of the insertion
    /// order, in that order; the rest keep their relative order. Slots are
    /// unchanged.
    fn reorder(&mut self, front: &[PropertyKey]) {
        let mut entries = Vec::with_capacity(self.map.len());
        for &key in front {
            if let Some(index) = self.map.get_mut(&key)
                && *index != NONE
            {
                entries.push(self.entries[*index as usize]);
                *index = NONE;
            }
        }
        for entry in &self.entries {
            if entry.slot != NONE && !front.contains(&entry.key) {
                entries.push(*entry);
            }
        }
        self.map.clear();
        for (index, entry) in entries.iter().enumerate() {
            self.map.insert(entry.key, index as u32);
        }
        self.entries = entries;
    }
}

pub struct Shape {
    /// Transition-tree parent; `None` for roots and dictionary shapes.
    pub parent: Option<ShapeId>,
    /// The property this node adds (meaningless when `count == 0`).
    pub key: PropertyKey,
    pub flags: PropertyFlags,
    pub slot: u32,
    /// Properties up to and including this node.
    pub count: u32,
    /// Slots used up to and including this node: `count` plus one per
    /// accessor, whose getter and setter take two.
    pub width: u32,
    pub prototype: Option<ObjectId>,
    pub kind: ObjectKind,
    /// Every property up to and including this node has the default
    /// attributes and a string key that is no array index: the insertion
    /// order is the order of the own keys, each has the slot of its position,
    /// and reading them runs nothing.
    /// False for a dictionary shape.
    pub plain: bool,
    /// Some property up to and including this node is enumerable and its key
    /// is no symbol. Meaningless for a dictionary shape.
    pub enumerable: bool,
    pub transitions: Transitions,
    /// Key → (slot, flags), built on the first lookup past
    /// [`TABLE_THRESHOLD`] properties.
    pub table: OnceCell<Box<Table>>,
    /// The prototype's validity cell as last seen, or [`NONE`].
    pub validity: ValidityCellId,
    pub dictionary: Option<Box<Dictionary>>,
}

/// The properties of a shape by key.
type Table = FxHashMap<PropertyKey, (u32, PropertyFlags)>;

impl Shape {
    fn root(prototype: Option<ObjectId>, kind: ObjectKind) -> Self {
        Shape {
            parent: None,
            key: PropertyKey::index(0).unwrap(),
            flags: PropertyFlags::DEFAULT,
            slot: NONE,
            count: 0,
            width: 0,
            prototype,
            kind,
            plain: true,
            enumerable: false,
            transitions: Transitions::None,
            table: OnceCell::new(),
            validity: ValidityCellId(NONE),
            dictionary: None,
        }
    }

    pub fn is_dictionary(&self) -> bool {
        self.dictionary.is_some()
    }

    /// Whether the lookup table has been built.
    pub fn has_table(&self) -> bool {
        self.table.get().is_some()
    }
}

impl Record for Shape {
    fn vacant() -> Self {
        Shape::root(None, ObjectKind::Free)
    }

    fn extra_bytes(&self) -> usize {
        self.dictionary
            .as_deref()
            .map_or(0, Dictionary::owned_bytes)
            + self.transitions.owned_bytes()
            + self
                .table
                .get()
                .map_or(0, |table| size_of_val(&**table) + table.allocation_size())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ValidityCell {
    pub valid: bool,
}

impl Record for ValidityCell {
    fn vacant() -> Self {
        ValidityCell { valid: false }
    }
}

/// Per-prototype bookkeeping. The table holding it is weak in its key and in
/// `dependents`; the collector prunes dead objects after marking.
#[derive(Default, Debug)]
pub struct PrototypeInfo {
    pub cell: Option<ValidityCellId>,
    /// Prototype objects whose `[[Prototype]]` is this object.
    pub dependents: Vec<ObjectId>,
}

/// How many root shapes [`Heap::last_roots`] keeps per kind.
pub(crate) const LAST_ROOTS: usize = 4;

/// Where the root shape under `prototype` is in its kind's row. Prototypes
/// made after each other often have ids that differ by a multiple of four.
#[inline]
fn last_root(prototype: u32) -> usize {
    ((prototype ^ (prototype >> 2) ^ (prototype >> 5)) as usize) % LAST_ROOTS
}

impl Heap {
    // ---- shape construction (raw: callers have passed a safepoint) ----

    #[inline]
    pub(crate) fn root_shape(
        &mut self,
        prototype: Option<ObjectId>,
        kind: ObjectKind,
        need: &Need,
    ) -> ShapeId {
        let key = (prototype.map_or(NONE, |p| p.0), kind);
        if let Some((cached, shape)) = self.last_roots[kind as usize][last_root(key.0)]
            && cached == key.0
        {
            return shape;
        }
        self.root_shape_slow(prototype, kind, key, need)
    }

    #[inline(never)]
    fn root_shape_slow(
        &mut self,
        prototype: Option<ObjectId>,
        kind: ObjectKind,
        key: (u32, ObjectKind),
        need: &Need,
    ) -> ShapeId {
        if let Some(&shape) = self.shape_roots.get(&key) {
            self.last_roots[kind as usize][last_root(key.0)] = Some((key.0, shape));
            return shape;
        }
        if let Some(prototype) = prototype {
            self.ensure_prototype(prototype);
        }
        // Root sharing is optional. Keep the caller's whole reservation
        // available for the object, payload, value ranges and any replay.
        let cache = if self.shape_roots.len() < self.shape_roots.capacity() {
            true
        } else if let Ok(table) = MapGrowth::for_insert(&self.shape_roots)
            && (self.gc.limits.max_bytes == usize::MAX
                || table.bytes
                    <= self
                        .remaining_bytes()
                        .saturating_sub(self.growth_bytes(need))
                        .saturating_sub(need.extra))
        {
            table.apply(&mut self.shape_roots);
            true
        } else {
            false
        };
        let shape = ShapeId(
            self.shapes
                .alloc(Shape::root(prototype, kind), &mut self.gc.room),
        );
        if cache {
            self.shape_roots.insert(key, shape);
        }
        self.last_roots[kind as usize][last_root(key.0)] = Some((key.0, shape));
        shape
    }

    pub(crate) fn dictionary_shape(
        &mut self,
        prototype: Option<ObjectId>,
        kind: ObjectKind,
        dictionary: Dictionary,
    ) -> ShapeId {
        if let Some(prototype) = prototype {
            self.ensure_prototype(prototype);
        }
        let mut shape = Shape::root(prototype, kind);
        shape.dictionary = Some(Box::new(dictionary));
        shape.plain = false;
        ShapeId(self.shapes.alloc(shape, &mut self.gc.room))
    }

    fn transition(
        &mut self,
        shape: ShapeId,
        key: PropertyKey,
        flags: PropertyFlags,
        remaining: usize,
    ) -> ShapeId {
        let parent = self.shapes.get(shape.0);
        if let Some(child) = parent.transitions.find(key, flags) {
            return child;
        }
        let mut child = Shape::root(parent.prototype, parent.kind);
        child.parent = Some(shape);
        child.key = key;
        child.flags = flags;
        child.slot = parent.width;
        child.count = parent.count + 1;
        child.width = parent.width + flags.width();
        let named = match key.kind() {
            KeyKind::String(id) => self.strings.get(id.0).array_index == NONE,
            KeyKind::Index(_) | KeyKind::Symbol(_) => false,
        };
        child.plain = parent.plain && named && flags == PropertyFlags::DEFAULT;
        child.enumerable = parent.enumerable
            || (flags.has(PropertyFlags::ENUMERABLE) && !matches!(key.kind(), KeyKind::Symbol(_)));
        let child = ShapeId(self.shapes.alloc(child, &mut self.gc.room));
        // A replay has already passed its safepoint for all the remaining
        // shapes. Never spend that reservation on a cache entry.
        let mut room = self.remaining_bytes();
        if room != usize::MAX {
            room = room.saturating_sub(self.shapes.growth_for(remaining, &self.gc.room));
        }
        let parent = self.shapes.get_mut(shape.0);
        let table = parent.table.take();
        let transitions = &mut parent.transitions;
        let old = transitions.owned_bytes();
        transitions.insert(key, flags, child, room);
        let new = transitions.owned_bytes();
        self.shapes.adjust_extra(old, new);
        self.gc.room.take(new.saturating_sub(old));
        if let Some(table) = table {
            self.pass_table(shape, child, table);
        }
        child
    }

    /// Gives a shape's lookup table to its new `child`, with the child's
    /// property. An object that is filled one property at a time, each looked
    /// up first, would otherwise build a table of all of them every time. The
    /// parent builds its own again if another object needs it. The table
    /// stays with the parent when it would have to grow.
    #[cold]
    fn pass_table(&mut self, parent: ShapeId, child: ShapeId, mut table: Box<Table>) {
        let owner = if table.len() < table.capacity() {
            let shape = self.shapes.get(child.0);
            table.insert(shape.key, (shape.slot, shape.flags));
            child
        } else {
            parent
        };
        let fresh = self.shapes.get(owner.0).table.set(table);
        debug_assert!(fresh.is_ok(), "one table per shape");
    }

    #[cold]
    fn build_table<'a>(&self, shape: &'a Shape) -> Option<&'a Table> {
        let mut current = shape;
        let mut table = FxHashMap::default();
        let room = self.remaining_bytes();
        if room <= size_of_val(&table) {
            return None;
        }
        table.try_reserve(current.count as usize).ok()?;
        let bytes = size_of_val(&table) + table.allocation_size();
        if bytes > room {
            return None;
        }
        while current.count > 0 {
            table.insert(current.key, (current.slot, current.flags));
            current = self
                .shapes
                .get(current.parent.expect("non-root shape has a parent").0);
        }
        self.shapes.adjust_extra(0, bytes);
        Some(shape.table.get_or_init(|| Box::new(table)))
    }

    // Keep the fallible index build and its fallback walk off the small
    // shape path. Both paths must return the same entry at the cap.
    #[cold]
    fn first_indexed_lookup(
        &self,
        shape: &Shape,
        key: PropertyKey,
    ) -> Option<(u32, PropertyFlags)> {
        match self.build_table(shape) {
            Some(table) => table.get(&key).copied(),
            None => self.lookup_transition_chain(shape, key),
        }
    }

    /// Looks `key` up in one shape.
    #[inline]
    pub fn shape_lookup(&self, shape: ShapeId, key: PropertyKey) -> Option<(u32, PropertyFlags)> {
        let record = self.shapes.get(shape.0);
        if let Some(dictionary) = &record.dictionary {
            return dictionary.find(key);
        }
        if record.count > TABLE_THRESHOLD {
            return match record.table.get() {
                Some(table) => table.get(&key).copied(),
                None => self.first_indexed_lookup(record, key),
            };
        }
        self.lookup_transition_chain(record, key)
    }

    #[inline]
    fn lookup_transition_chain(
        &self,
        record: &Shape,
        key: PropertyKey,
    ) -> Option<(u32, PropertyFlags)> {
        let mut current = record;
        while current.count > 0 {
            if current.key == key {
                return Some((current.slot, current.flags));
            }
            current = self
                .shapes
                .get(current.parent.expect("non-root shape has a parent").0);
        }
        None
    }

    /// `(key, flags, slot)` of every property in insertion order.
    pub fn shape_entries(&self, shape: ShapeId) -> Vec<(PropertyKey, PropertyFlags, u32)> {
        let record = self.shapes.get(shape.0);
        if let Some(dictionary) = &record.dictionary {
            return dictionary
                .entries()
                .map(|entry| (entry.key, entry.flags, entry.slot))
                .collect();
        }
        let mut entries = Vec::with_capacity(record.count as usize);
        let mut current = record;
        while current.count > 0 {
            entries.push((current.key, current.flags, current.slot));
            current = self
                .shapes
                .get(current.parent.expect("non-root shape has a parent").0);
        }
        entries.reverse();
        entries
    }

    /// The shape of `object` when its own properties are all of a
    /// [plain](Shape::plain) shape: a copy or a listing of them runs no
    /// JavaScript.
    #[inline]
    pub(crate) fn plain_shape(&self, object: ObjectId) -> Option<&Shape> {
        let header = self.objects.get(object.0);
        let shape = self.shapes.get(header.shape.0);
        (shape.plain
            && header.elements_log == u8::MAX
            && !header.kind.is_exotic()
            && !matches!(header.kind, ObjectKind::Array | ObjectKind::Arguments))
        .then_some(shape)
    }

    /// The nodes of a transition shape that add its properties, the last one
    /// first.
    #[inline]
    pub(crate) fn shape_nodes<'a>(&'a self, shape: &'a Shape) -> impl Iterator<Item = &'a Shape> {
        let mut current = Some(shape);
        core::iter::from_fn(move || {
            let shape = current.filter(|shape| shape.count > 0)?;
            current = shape.parent.map(|parent| self.shapes.get(parent.0));
            Some(shape)
        })
    }

    /// The enumerable own properties of an ordinary object or an array in the
    /// order of its keys, when reading them runs no JavaScript: `None` with
    /// an accessor, an index key outside the elements or another kind of
    /// object. The values live as long as `object` keeps them.
    pub(crate) fn data_entries(&self, object: ObjectId) -> Option<Vec<(PropertyKey, Value)>> {
        let header = self.objects.get(object.0);
        let mut elements = header.elements();
        match header.kind {
            ObjectKind::Ordinary => {}
            ObjectKind::Array => elements.len = elements.len.min(header.payload),
            _ => return None,
        }
        let shape = self.shapes.get(header.shape.0);
        let named = shape.dictionary.as_ref().map_or(shape.count, |dictionary| {
            dictionary.entries().size_hint().0 as u32
        });
        let mut entries = Vec::with_capacity((elements.len + named) as usize);
        for index in 0..elements.len {
            let value = self.values.get(elements, index);
            if !value.is_empty() {
                entries.push((PropertyKey::index(index)?, value));
            }
        }
        let slots = header.slots();
        let start = entries.len();
        let mut symbols = false;
        let mut take = |key: PropertyKey, flags: PropertyFlags, slot| {
            match key.kind() {
                KeyKind::Index(_) => return false,
                KeyKind::String(id) if self.strings.get(id.0).array_index != NONE => return false,
                KeyKind::String(_) => {}
                KeyKind::Symbol(id) if self.symbols.get(id.0).private => return true,
                KeyKind::Symbol(_) => symbols = true,
            }
            if flags.has(PropertyFlags::ACCESSOR) {
                return false;
            }
            if flags.has(PropertyFlags::ENUMERABLE) {
                entries.push((key, self.values.get(slots, slot)));
            }
            true
        };
        match &shape.dictionary {
            Some(dictionary) => {
                if !dictionary
                    .entries()
                    .all(|entry| take(entry.key, entry.flags, entry.slot))
                {
                    return None;
                }
            }
            None => {
                if !self
                    .shape_nodes(shape)
                    .all(|node| take(node.key, node.flags, node.slot))
                {
                    return None;
                }
                entries[start..].reverse();
            }
        }
        if symbols {
            // Symbols follow the strings.
            entries[start..].sort_by_key(|(key, _)| matches!(key.kind(), KeyKind::Symbol(_)));
        }
        Some(entries)
    }

    /// Whether `object` has a named own property, or one with an index key
    /// outside its elements, that is enumerable. Symbols do not count.
    pub(crate) fn has_enumerable_named(&self, object: ObjectId) -> bool {
        let shape = self.shapes.get(self.objects.get(object.0).shape.0);
        match &shape.dictionary {
            None => shape.enumerable,
            Some(dictionary) => dictionary.entries().any(|entry| {
                entry.flags.has(PropertyFlags::ENUMERABLE)
                    && !matches!(entry.key.kind(), KeyKind::Symbol(_))
            }),
        }
    }

    /// Gives `target` the shape of `source` and copies its values: every
    /// property of a [plain](Heap::plain_shape) object at once. False, with
    /// nothing done, unless `target` is an extensible object of the same kind
    /// and prototype without properties. Both are rooted by the caller.
    pub(crate) fn copy_plain_object(
        &mut self,
        target: ObjectId,
        source: ObjectId,
    ) -> Result<bool, HeapError> {
        let (to, from) = (*self.objects.get(target.0), *self.objects.get(source.0));
        let (empty, full) = (self.shapes.get(to.shape.0), self.shapes.get(from.shape.0));
        if empty.count != 0
            || empty.is_dictionary()
            || !full.plain
            || to.kind != from.kind
            || empty.prototype != full.prototype
            || !to.has(flags::EXTENSIBLE)
            || to.has(flags::USED_AS_PROTOTYPE)
        {
            return Ok(false);
        }
        let width = full.width;
        let mut slots = to.slots();
        if width > slots.len {
            let need = Need {
                values: [width, 0],
                ..Need::default()
            };
            self.safepoint(&need, &[Value::object(target), Value::object(source)])?;
            slots = self.values.grow_slots(slots, width, &mut self.gc.room);
        }
        let from_slots = from.slots();
        for slot in 0..width {
            let value = self.values.get(from_slots, slot);
            self.values.set(slots, slot, value);
        }
        let header = self.objects.get_mut(target.0);
        header.set_slots(slots);
        header.shape = from.shape;
        Ok(true)
    }

    pub fn shape(&self, shape: ShapeId) -> &Shape {
        self.shapes.get(shape.0)
    }

    pub(crate) fn prototype_of_shape(&self, shape: ShapeId) -> Option<ObjectId> {
        self.shapes.get(shape.0).prototype
    }

    pub fn shape_of(&self, object: ObjectId) -> ShapeId {
        self.objects.get(object.0).shape
    }

    pub fn is_dictionary(&self, object: ObjectId) -> bool {
        self.objects.get(object.0).has(flags::DICTIONARY)
    }

    pub fn prototype_of(&self, object: ObjectId) -> Option<ObjectId> {
        self.shapes
            .get(self.objects.get(object.0).shape.0)
            .prototype
    }

    // ---- properties ----

    /// The slot and flags of an own named property.
    #[inline]
    pub fn lookup_own(&self, object: ObjectId, key: PropertyKey) -> Option<(u32, PropertyFlags)> {
        self.shape_lookup(self.objects.get(object.0).shape, key)
    }

    /// Reserve a batch of methods on a singleton builtin. Resolving one
    /// method changes one entry without replaying a chain of transitions.
    pub(crate) fn reserve_methods(
        &mut self,
        object: ObjectId,
        count: usize,
    ) -> Result<(), HeapError> {
        self.prepare_dictionary(
            object,
            DictionaryEdit::Batch(count),
            &[Value::object(object)],
        )
    }

    /// Makes a new object without properties hold `count` index keys far
    /// apart as named properties: elements would be mostly holes.
    pub(crate) fn reserve_sparse(
        &mut self,
        object: ObjectId,
        count: usize,
    ) -> Result<(), HeapError> {
        self.reserve_methods(object, count)?;
        self.make_sparse(object)
    }

    pub(crate) fn add_pending_method(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        method: Native,
    ) -> Result<(), HeapError> {
        debug_assert!(self.is_dictionary(object));
        self.dictionary_add(
            object,
            key,
            flags.with(PropertyFlags::AUTOINIT),
            [Value::UNDEFINED; 2],
        )?;
        let shape = self.shape_of(object);
        let dict = self.shapes.get_mut(shape.0).dictionary.as_mut().unwrap();
        let entry = dict.entries.last_mut().expect("the new method");
        debug_assert_eq!(entry.key, key);
        entry.method = Some(method);
        Ok(())
    }

    /// Release spare entry capacity left after the last constant or
    /// constructor link was installed alongside the method list.
    pub(crate) fn trim_method_tables(&mut self) {
        let mut released = 0;
        for index in 0..self.shapes.slot_count() as u32 {
            if self.shapes.is_live(index)
                && let Some(dict) = self.shapes.get_mut(index).dictionary.as_mut()
                && dict.entries.iter().any(|e| e.method.is_some())
            {
                let old = dict.entries.capacity();
                dict.entries.shrink_to_fit();
                released += (old - dict.entries.capacity()) * size_of::<DictEntry>();
            }
        }
        self.shapes.adjust_extra(released, 0);
    }

    pub(crate) fn pending_method(&self, object: ObjectId, key: PropertyKey) -> Option<Native> {
        let dict = self.shape(self.shape_of(object)).dictionary.as_ref()?;
        dict.entries[*dict.map.get(&key)? as usize].method
    }

    /// Whether `object` is a pending closure: a function whose shape has more
    /// slots than its range, the `AUTOINIT` entries of
    /// [`Heap::pending_closure_shape`] not yet materialized.
    #[inline(always)]
    pub fn is_pending_closure(&self, object: ObjectId) -> bool {
        let header = self.objects.get(object.0);
        header.kind == ObjectKind::Function
            && header.slots().len < self.shapes.get(header.shape.0).width
    }

    /// Gives a new closure, allocated with no slots, the shape reached from
    /// the root for its prototype by adding `entries` with the `AUTOINIT`
    /// flag: its keys and attributes without their values. Returns the shape.
    pub(crate) fn pending_closure_shape(
        &mut self,
        function: ObjectId,
        entries: &[(PropertyKey, PropertyFlags)],
    ) -> Result<ShapeId, HeapError> {
        debug_assert_eq!(self.objects.get(function.0).slots().len, 0);
        let need = Need {
            shapes: entries.len() + 1,
            ..Need::default()
        };
        self.safepoint(&need, &[Value::object(function)])?;
        let mut shape = self.root_shape(self.prototype_of(function), ObjectKind::Function, &need);
        for (index, &(key, flags)) in entries.iter().enumerate() {
            shape = self.transition(
                shape,
                key,
                flags.with(PropertyFlags::AUTOINIT),
                entries.len() - index - 1,
            );
        }
        self.objects.get_mut(function.0).shape = shape;
        Ok(shape)
    }

    /// Prepare the slots and the entire chain before replacing AUTOINIT.
    /// The pending shape, its parent chain and any cached shape are roots.
    pub(crate) fn unpend_closure(
        &mut self,
        function: ObjectId,
        cached: Option<ShapeId>,
        values: &[Value],
    ) -> Result<ShapeId, HeapError> {
        debug_assert!(self.is_pending_closure(function));
        let count = values.len();
        let need = Need {
            shapes: if cached.is_some() { 0 } else { count },
            values: [count as u32, 0],
            ..Need::default()
        };
        self.roots.stack.push(Value::object(function));
        let result = self.safepoint(&need, values);
        self.roots.stack.pop_one();
        result?;
        let slots = self.values.alloc_slots(count as u32, &mut self.gc.room);
        let shape = cached.unwrap_or_else(|| {
            // A closure has length, name and optionally prototype. Walk
            // back to its existing root, then replay with ordinary flags.
            let mut shape = self.shape_of(function);
            let mut path = [shape; 3];
            for child in path[..count].iter_mut().rev() {
                *child = shape;
                shape = self.shape(shape).parent.expect("pending closure entry");
            }
            for (i, &child) in path[..count].iter().enumerate() {
                let entry = self.shape(child);
                let flags = PropertyFlags(entry.flags.bits() & !PropertyFlags::AUTOINIT);
                shape = self.transition(shape, entry.key, flags, count - i - 1);
            }
            shape
        });
        self.objects.get_mut(function.0).set_slots(slots);
        self.apply_closure_shape(function, shape, values);
        if self.header(function).has(flags::USED_AS_PROTOTYPE) {
            self.invalidate(function);
        }
        Ok(shape)
    }

    /// `values[start + slot]`: one header load, one value load.
    #[inline]
    #[track_caller]
    pub fn get_slot(&self, object: ObjectId, slot: u32) -> Value {
        let header = self.objects.get(object.0);
        debug_assert!(
            slot < header.slots().len,
            "slot {slot} outside the object's range"
        );
        self.values.get_at(header.slots_start + slot)
    }

    #[inline]
    #[track_caller]
    pub fn set_slot(&mut self, object: ObjectId, slot: u32, value: Value) {
        let header = self.objects.get(object.0);
        debug_assert!(
            slot < header.slots().len,
            "slot {slot} outside the object's range"
        );
        self.values.set_at(header.slots_start + slot, value);
    }

    /// The first stored slot of a named property, following the prototype
    /// chain. Use [`crate::Runtime::get`] to resolve lazy methods, pending
    /// closure properties and accessors.
    pub fn get_property(&self, object: ObjectId, key: PropertyKey) -> Option<Value> {
        let mut current = object;
        loop {
            if let Some((slot, _)) = self.lookup_own(current, key) {
                return Some(self.get_slot(current, slot));
            }
            current = self.prototype_of(current)?;
        }
    }

    /// Adds a new own data property. `DuplicateKey` if it already exists.
    #[inline]
    pub fn add_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        value: Value,
    ) -> Result<(), HeapError> {
        debug_assert!(!flags.has(PropertyFlags::ACCESSOR), "add_accessor");
        self.add_slots(object, key, flags, [value, Value::UNDEFINED])
    }

    /// Adds a new own accessor property: `getter` and `setter` take two
    /// consecutive slots, `undefined` for an absent half. `lookup_own`
    /// reports the getter's slot.
    pub fn add_accessor(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        getter: Value,
        setter: Value,
    ) -> Result<(), HeapError> {
        debug_assert!(flags.has(PropertyFlags::ACCESSOR));
        self.add_slots(object, key, flags, [getter, setter])
    }

    #[inline]
    fn add_slots(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        values: [Value; 2],
    ) -> Result<(), HeapError> {
        if let KeyKind::Index(_) = key.kind() {
            self.note_prototype_index(object);
        }
        // Fast path: a known transition and free slots. A transition for
        // `key` proves the current shape lacks it (shapes are immutable), so
        // no duplicate check, and nothing is allocated.
        let header = self.objects.get(object.0);
        if !header.has(flags::DICTIONARY) {
            let slots = header.slots();
            let shape = self.shapes.get(header.shape.0);
            let width = shape.width;
            if width + flags.width() <= slots.len
                && let Some(next) = shape.transitions.find(key, flags)
            {
                let header = self.objects.get_mut(object.0);
                header.shape = next;
                let prototype = header.has(flags::USED_AS_PROTOTYPE);
                self.values.set_at(slots.start + width, values[0]);
                if flags.width() == 2 {
                    self.values.set_at(slots.start + width + 1, values[1]);
                }
                if prototype {
                    self.invalidate(object);
                }
                return Ok(());
            }
        }
        self.add_property_slow(object, key, flags, values)
    }

    #[inline(never)]
    fn add_property_slow(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        values: [Value; 2],
    ) -> Result<(), HeapError> {
        debug_assert!(!self.is_pending_closure(object), "a pending closure");
        let header = *self.objects.get(object.0);
        if header.has(flags::DICTIONARY) {
            return self.dictionary_add(object, key, flags, values);
        }
        let shape = self.shapes.get(header.shape.0);
        let (count, width) = (shape.count, shape.width);
        let known = shape.transitions.find(key, flags);
        // A known transition proves the key is absent. Otherwise reuse a
        // table or walk at most DICTIONARY_THRESHOLD entries, so growing an
        // object doesn't build a table for every intermediate shape.
        if known.is_none() {
            let duplicate = match shape.table.get() {
                Some(table) => table.contains_key(&key),
                None => self.lookup_transition_chain(shape, key).is_some(),
            };
            if duplicate {
                return Err(HeapError::DuplicateKey);
            }
        }
        let keep = [Value::object(object), key.to_value(), values[0], values[1]];
        if count >= DICTIONARY_THRESHOLD {
            return self.dictionary_add(object, key, flags, values);
        }
        let slots = header.slots();
        let needed = width + flags.width();
        let grow = needed > slots.len;
        let new_len = (slots.len * 2).max(needed).max(4);
        let collections = self.gc.stats.collections;
        if grow || known.is_none() {
            let need = Need {
                shapes: 1,
                values: [if grow { new_len } else { 0 }, 0],
                ..Need::default()
            };
            self.safepoint(&need, &keep)?;
        }
        // The object was rooted, so its shape and ranges are unchanged. A
        // known child is reused only if no collection ran: it is reachable
        // only through the weak transition and may have died.
        let mut slots = slots;
        if grow {
            slots = self.values.grow_slots(slots, new_len, &mut self.gc.room);
        }
        let next = match known {
            Some(child) if self.gc.stats.collections == collections => child,
            _ => self.transition(header.shape, key, flags, 0),
        };
        let header = self.objects.get_mut(object.0);
        header.shape = next;
        header.set_slots(slots);
        let prototype = header.has(flags::USED_AS_PROTOTYPE);
        self.values.set(slots, width, values[0]);
        if flags.width() == 2 {
            self.values.set(slots, width + 1, values[1]);
        }
        if prototype {
            self.invalidate(object);
        }
        Ok(())
    }

    /// Reserve a dense-to-sparse conversion as one operation. Publishing
    /// just a prefix would leave the same keys in both representations
    /// after an error, and even a retry could then hit DuplicateKey.
    pub(crate) fn copy_elements_to_slots(
        &mut self,
        object: ObjectId,
        limit: u32,
    ) -> Result<(), HeapError> {
        let header = *self.header(object);
        let elements = header.elements();
        let shape = self.shape(header.shape);
        let mut count = 0;
        for index in 0..limit {
            if self.values.get(elements, index).is_empty() {
                continue;
            }
            let key = PropertyKey::index(index).ok_or(HeapError::OutOfMemory)?;
            let present = match &shape.dictionary {
                Some(dict) => dict.find(key),
                None => self.lookup_transition_chain(shape, key),
            };
            if present.is_some() {
                return Err(HeapError::DuplicateKey);
            }
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }
        let keep = [Value::object(object)];
        let dictionary = shape.dictionary.is_some() || shape.count + count > DICTIONARY_THRESHOLD;
        let mut width = shape.width;
        if dictionary {
            self.prepare_dictionary(object, DictionaryEdit::Batch(count as usize), &keep)?;
        } else {
            let slots = header.slots();
            let end = width + count;
            let need = Need {
                shapes: count as usize,
                values: [if end > slots.len { end.max(4) } else { 0 }, 0],
                ..Need::default()
            };
            self.safepoint(&need, &keep)?;
            if end > slots.len {
                let slots = self.values.grow_slots(slots, end.max(4), &mut self.gc.room);
                self.objects.get_mut(object.0).set_slots(slots);
                self.dictionary_changed(object);
            }
        }

        // No safepoint below. Dense values remained rooted throughout.
        let header = *self.header(object);
        let slots = header.slots();
        let mut shape = header.shape;
        for index in 0..limit {
            let value = self.values.get(elements, index);
            if value.is_empty() {
                continue;
            }
            let key = PropertyKey::index(index).expect("checked index");
            count -= 1;
            let slot = if dictionary {
                let dict = self.shapes.get_mut(shape.0).dictionary.as_mut().unwrap();
                dict.insert(key, PropertyFlags::DEFAULT, &self.values, slots)
            } else {
                shape = self.transition(shape, key, PropertyFlags::DEFAULT, count as usize);
                let slot = width;
                width += 1;
                slot
            };
            self.values.set(slots, slot, value);
        }
        self.objects.get_mut(object.0).shape = shape;
        self.dictionary_changed(object);
        if header.has(flags::USED_AS_PROTOTYPE) {
            self.note_prototype_index(object);
            self.invalidate(object);
        }
        Ok(())
    }

    fn dictionary_add(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        values: [Value; 2],
    ) -> Result<(), HeapError> {
        if let Some(dictionary) = &self.shape(self.shape_of(object)).dictionary
            && dictionary.find(key).is_some()
        {
            return Err(HeapError::DuplicateKey);
        }
        let keep = [Value::object(object), key.to_value(), values[0], values[1]];
        self.renew_dictionary(object, Cached::Absent, &keep)?;
        self.prepare_dictionary(object, DictionaryEdit::Insert(flags), &keep)?;
        let header = *self.objects.get(object.0);
        let slots = header.slots();
        let dictionary = self
            .shapes
            .get_mut(header.shape.0)
            .dictionary
            .as_deref_mut()
            .expect("dictionary shape");
        let slot = dictionary.insert(key, flags, &self.values, slots);
        self.values.set(slots, slot, values[0]);
        if flags.width() == 2 {
            self.values.set(slots, slot + 1, values[1]);
        }
        self.dictionary_changed(object);
        if header.has(flags::USED_AS_PROTOTYPE) {
            self.invalidate(object);
        }
        Ok(())
    }

    /// Whether an inline cache may hold what [`Heap::note_cached`] names of
    /// `object`, a dictionary.
    pub(crate) fn may_cache_dictionary(&self, object: ObjectId) -> bool {
        self.shape(self.shape_of(object))
            .dictionary
            .as_ref()
            .is_some_and(|dictionary| dictionary.renewals < MAX_RENEWALS)
    }

    /// Notes that an inline cache holds something of `object`, if that is a
    /// dictionary.
    pub(crate) fn note_cached(&mut self, object: ObjectId, what: Cached) {
        let shape = self.shape_of(object);
        if let Some(dictionary) = &mut self.shapes.get_mut(shape.0).dictionary {
            dictionary.cached |= what as u8;
        }
    }

    /// Gives a dictionary object a new shape before an edit that would make
    /// what a cache holds of it (`what`) wrong. `keep` as in
    /// [`Heap::prepare_dictionary`].
    #[inline]
    fn renew_dictionary(
        &mut self,
        object: ObjectId,
        what: Cached,
        keep: &[Value],
    ) -> Result<(), HeapError> {
        let shape = self.shape(self.shape_of(object));
        match &shape.dictionary {
            Some(dictionary) if dictionary.cached & what as u8 != 0 => {
                self.renew_dictionary_slow(object, keep)
            }
            _ => Ok(()),
        }
    }

    #[cold]
    fn renew_dictionary_slow(&mut self, object: ObjectId, keep: &[Value]) -> Result<(), HeapError> {
        let need = Need {
            shapes: 1,
            ..Need::default()
        };
        self.safepoint(&need, keep)?;
        let old = self.shapes.get_mut(self.objects.get(object.0).shape.0);
        let mut shape = Shape::root(old.prototype, old.kind);
        shape.validity = old.validity;
        let mut dictionary = old.dictionary.take().expect("a dictionary shape");
        dictionary.cached = 0;
        dictionary.renewals += 1;
        self.shapes.adjust_extra(dictionary.owned_bytes(), 0);
        shape.dictionary = Some(dictionary);
        shape.plain = false;
        let shape = ShapeId(self.shapes.alloc(shape, &mut self.gc.room));
        self.objects.get_mut(object.0).shape = shape;
        Ok(())
    }

    /// Bumps the global generation when `object` is the global object: an
    /// insert, remove or reflag of its dictionary moves a slot or a flag that a
    /// global cache entry may hold.
    #[inline]
    fn dictionary_changed(&mut self, object: ObjectId) {
        if self.objects.get(object.0).kind == ObjectKind::GlobalObject {
            self.bump_global_generation();
        }
    }

    /// Admit conversion, keys, holes and value slots together. The original
    /// shape and descriptor remain usable until every reservation succeeds.
    /// `keep` includes the receiver and any uninstalled keys and values.
    fn prepare_dictionary(
        &mut self,
        object: ObjectId,
        edit: DictionaryEdit,
        keep: &[Value],
    ) -> Result<(), HeapError> {
        debug_assert!(!self.is_pending_closure(object));
        let header = *self.objects.get(object.0);
        let shape = self.shapes.get(header.shape.0);
        let (prototype, kind) = (shape.prototype, shape.kind);
        let mut fresh = if shape.dictionary.is_none() {
            Some(Dictionary::from_entries(
                self.shape_entries(header.shape),
                &edit,
            )?)
        } else {
            None
        };
        let dict = shape.dictionary.as_deref().or(fresh.as_ref()).unwrap();
        let slots = header.slots();
        let end = match edit {
            DictionaryEdit::Batch(count) => {
                let mut free = dict.free_head;
                let mut extra = count as u32;
                while let Some(slot) = free
                    && extra != 0
                {
                    extra -= 1;
                    free = self.values.get(slots, slot).as_int32().map(|n| n as u32);
                }
                dict.next_slot
                    .checked_add(extra)
                    .ok_or(HeapError::OutOfMemory)?
            }
            DictionaryEdit::Insert(flags) => dict.next_slot(flags) + flags.width(),
            DictionaryEdit::Reslot(flags) if flags.width() == 2 => dict.next_slot + 2,
            _ => 0,
        };
        let insert = match edit {
            DictionaryEdit::Insert(_) => 1,
            DictionaryEdit::Batch(count) => count,
            _ => 0,
        };
        let new_len = if end > slots.len {
            (slots.len * 2).max(end).max(4)
        } else {
            0
        };
        let entries = Growth::for_len(&dict.entries, dict.entries.len() + insert);
        let map = if insert > dict.map.capacity() - dict.map.len() {
            Some(MapGrowth::for_more(&dict.map, insert)?)
        } else {
            None
        };
        if fresh.is_none() && new_len == 0 && entries.bytes == 0 && map.is_none() {
            return Ok(());
        }
        let extra = fresh.as_ref().map_or(0, Dictionary::owned_bytes)
            + entries.bytes
            + map.as_ref().map_or(0, |m| m.bytes);
        let need = Need {
            shapes: usize::from(fresh.is_some()),
            values: [new_len, 0],
            extra,
            ..Need::default()
        };
        self.safepoint(&need, keep)?;
        let dict = match &mut fresh {
            Some(dict) => dict,
            None => self
                .shapes
                .get_mut(header.shape.0)
                .dictionary
                .as_deref_mut()
                .unwrap(),
        };
        let old = dict.owned_bytes();
        entries.reserve(&mut dict.entries)?;
        if let Some(map) = map {
            map.apply(&mut dict.map);
        }
        let new = dict.owned_bytes();
        if let Some(dict) = fresh {
            let shape = self.dictionary_shape(prototype, kind, dict);
            let header = self.objects.get_mut(object.0);
            header.shape = shape;
            header.flags |= flags::DICTIONARY;
        } else {
            self.shapes.adjust_extra(old, new);
        }
        if new_len != 0 {
            let slots = self.values.grow_slots(slots, new_len, &mut self.gc.room);
            self.objects.get_mut(object.0).set_slots(slots);
            self.dictionary_changed(object);
        }
        Ok(())
    }

    /// Moves the own properties `front` names to the start of a dictionary
    /// object's key order, in that order (realm setup: the global object's
    /// order is QuickJS's, not the install order). Values keep their slots.
    pub fn reorder_dictionary(&mut self, object: ObjectId, front: &[PropertyKey]) {
        let header = *self.objects.get(object.0);
        debug_assert!(header.has(flags::DICTIONARY), "a dictionary object");
        if let Some(dictionary) = self
            .shapes
            .get_mut(header.shape.0)
            .dictionary
            .as_deref_mut()
        {
            let old = dictionary.owned_bytes();
            dictionary.reorder(front);
            let new = dictionary.owned_bytes();
            self.shapes.adjust_extra(old, new);
            self.dictionary_changed(object);
        }
    }

    /// Deletes an own property; returns whether it existed. The object enters
    /// dictionary mode.
    pub fn delete_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
    ) -> Result<bool, HeapError> {
        let Some((_, flags)) = self.lookup_own(object, key) else {
            return Ok(false);
        };
        if !self.is_dictionary(object) {
            self.prepare_dictionary(object, DictionaryEdit::Remove, &[Value::object(object)])?;
        }
        if !flags.has(PropertyFlags::AUTOINIT) {
            self.renew_dictionary(object, Cached::Own, &[Value::object(object)])?;
        }
        let header = *self.objects.get(object.0);
        let dictionary = self
            .shapes
            .get_mut(header.shape.0)
            .dictionary
            .as_deref_mut()
            .expect("dictionary shape");
        let slot = dictionary.remove(key).expect("present key");
        for slot in slot..slot + flags.width() {
            dictionary.release_slot(&mut self.values, header.slots(), slot);
        }
        self.dictionary_changed(object);
        if header.has(flags::USED_AS_PROTOTYPE) {
            self.invalidate(object);
        }
        Ok(true)
    }

    /// Changes the flags of an own property, keeping its slot. Returns whether
    /// the property exists.
    pub fn set_property_flags(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
    ) -> Result<bool, HeapError> {
        let Some((_, old)) = self.lookup_own(object, key) else {
            return Ok(false);
        };
        if old == flags {
            return Ok(true);
        }
        debug_assert!(!self.is_pending_closure(object), "a pending closure");
        debug_assert_eq!(old.width(), flags.width(), "a data/accessor change");
        // No entry holds a property that is yet to be made.
        if !old.has(PropertyFlags::AUTOINIT) {
            self.renew_dictionary(object, Cached::Own, &[Value::object(object)])?;
        }
        let header = *self.objects.get(object.0);
        if header.has(flags::DICTIONARY) {
            let dictionary = self
                .shapes
                .get_mut(header.shape.0)
                .dictionary
                .as_deref_mut()
                .expect("dictionary shape");
            dictionary.set_flags(key, flags);
            self.dictionary_changed(object);
        } else {
            let mut entries = self.shape_entries(header.shape);
            for entry in &mut entries {
                if entry.0 == key {
                    entry.1 = flags;
                }
            }
            let prototype = self.prototype_of(object);
            self.replay_shape(object, prototype, &entries)?;
        }
        if header.has(flags::USED_AS_PROTOTYPE) {
            self.invalidate(object);
        }
        Ok(true)
    }

    /// Makes every own property non-configurable, and every data property
    /// non-writable when `frozen`, replaying the shape once instead of once
    /// for each property. False for a dictionary or with a property yet to
    /// be made: the caller reflags them one by one.
    pub(crate) fn restrict_properties(
        &mut self,
        object: ObjectId,
        frozen: bool,
    ) -> Result<bool, HeapError> {
        let header = *self.objects.get(object.0);
        if header.has(flags::DICTIONARY) {
            return Ok(false);
        }
        let mut entries = self.shape_entries(header.shape);
        let mut changed = false;
        for (_, flags, _) in &mut entries {
            if flags.has(PropertyFlags::AUTOINIT) {
                return Ok(false);
            }
            let mut kept = flags.0 & !PropertyFlags::CONFIGURABLE;
            if frozen && !flags.has(PropertyFlags::ACCESSOR) {
                kept &= !PropertyFlags::WRITABLE;
            }
            changed |= kept != flags.0;
            flags.0 = kept;
        }
        if !changed {
            return Ok(true);
        }
        let prototype = self.prototype_of(object);
        self.replay_shape(object, prototype, &entries)?;
        if header.has(flags::USED_AS_PROTOTYPE) {
            self.invalidate(object);
        }
        Ok(true)
    }

    /// Replaces an own property's flags and values, keeping its place in the
    /// key order. A change between data and accessor moves the object to
    /// dictionary mode. `values` are rooted for the call.
    pub fn reshape_property(
        &mut self,
        object: ObjectId,
        key: PropertyKey,
        flags: PropertyFlags,
        values: [Value; 2],
    ) -> Result<(), HeapError> {
        let (old_slot, old) = self.lookup_own(object, key).expect("an own property");
        let mark = self.roots.stack.mark();
        self.roots.stack.push(values[0]);
        self.roots.stack.push(values[1]);
        let result = (|| {
            let slot = if old.width() == flags.width() {
                self.set_property_flags(object, key, flags)?;
                old_slot
            } else {
                if !old.has(PropertyFlags::AUTOINIT) {
                    self.renew_dictionary(object, Cached::Own, &[Value::object(object)])?;
                }
                self.prepare_dictionary(
                    object,
                    DictionaryEdit::Reslot(flags),
                    &[Value::object(object)],
                )?;
                let header = *self.objects.get(object.0);
                let dictionary = self
                    .shapes
                    .get_mut(header.shape.0)
                    .dictionary
                    .as_deref_mut()
                    .expect("dictionary shape");
                let slot = dictionary.reslot(key, flags).expect("present key");
                // A former setter's slot becomes the new data slot. Either
                // way only the first old slot joins the free list.
                dictionary.release_slot(&mut self.values, header.slots(), old_slot);
                self.dictionary_changed(object);
                if header.has(flags::USED_AS_PROTOTYPE) {
                    self.invalidate(object);
                }
                slot
            };
            self.set_slot(object, slot, values[0]);
            if flags.width() == 2 {
                self.set_slot(object, slot + 1, values[1]);
            }
            Ok(())
        })();
        self.roots.stack.truncate(mark);
        result
    }

    /// Gives a transition-tree object the shape reached from the root for
    /// `(prototype, kind)` by adding `entries` in order. Slots keep their
    /// positions.
    fn replay_shape(
        &mut self,
        object: ObjectId,
        prototype: Option<ObjectId>,
        entries: &[(PropertyKey, PropertyFlags, u32)],
    ) -> Result<(), HeapError> {
        let need = Need {
            shapes: entries.len() + 1,
            ..Need::default()
        };
        let proto_value = prototype.map_or(Value::UNDEFINED, Value::object);
        self.safepoint(&need, &[Value::object(object), proto_value])?;
        let kind = self.shapes.get(self.objects.get(object.0).shape.0).kind;
        let mut shape = self.root_shape(prototype, kind, &need);
        for (index, &(key, flags, slot)) in entries.iter().enumerate() {
            debug_assert_eq!(slot, self.shapes.get(shape.0).width);
            shape = self.transition(shape, key, flags, entries.len() - index - 1);
        }
        self.objects.get_mut(object.0).shape = shape;
        Ok(())
    }

    /// Sets `[[Prototype]]`. `PrototypeCycle` if `prototype` inherits from
    /// `object`.
    pub fn set_prototype(
        &mut self,
        object: ObjectId,
        prototype: Option<ObjectId>,
    ) -> Result<(), HeapError> {
        let old = self.prototype_of(object);
        if old == prototype {
            return Ok(());
        }
        let mut walk = prototype;
        while let Some(current) = walk {
            if current == object {
                return Err(HeapError::PrototypeCycle);
            }
            walk = self.prototype_of(current);
        }
        let new = prototype.map_or(Value::NULL, Value::object);
        self.renew_dictionary(object, Cached::Absent, &[Value::object(object), new])?;
        let header = *self.objects.get(object.0);
        if header.has(flags::DICTIONARY) {
            if let Some(prototype) = prototype {
                self.ensure_prototype(prototype);
            }
            let shape = self.shapes.get_mut(header.shape.0);
            shape.prototype = prototype;
            shape.validity = ValidityCellId(NONE);
        } else {
            let entries = self.shape_entries(header.shape);
            self.replay_shape(object, prototype, &entries)?;
        }
        if header.has(flags::USED_AS_PROTOTYPE) {
            if let Some(old) = old
                && let Some(info) = self.prototypes.get_mut(&old)
            {
                info.dependents.retain(|&dependent| dependent != object);
            }
            // No cache on this subtree can survive the change. Register
            // the path through the new parent on its next guarded lookup.
            self.forget_chain(object);
        }
        Ok(())
    }

    /// Own keys in `[[OwnPropertyKeys]]` order: array indices ascending
    /// (elements and named), then strings, then symbols, each in insertion
    /// order. Private names are hidden.
    pub fn own_keys(&self, object: ObjectId) -> Vec<PropertyKey> {
        let header = self.objects.get(object.0);
        let mut indices = Vec::new();
        let elements = header.elements();
        let element_count = if header.kind == ObjectKind::Array {
            header.payload.min(elements.len)
        } else {
            elements.len
        };
        for index in 0..element_count {
            if !self.values.get(elements, index).is_empty()
                && let Some(key) = PropertyKey::index(index)
            {
                indices.push((index, key));
            }
        }
        let mut strings = Vec::new();
        let mut symbols = Vec::new();
        for (key, _, _) in self.shape_entries(header.shape) {
            match key.kind() {
                KeyKind::Index(index) => indices.push((index, key)),
                KeyKind::String(id) => match self.strings.get(id.0).array_index {
                    NONE => strings.push(key),
                    index => indices.push((index, key)),
                },
                KeyKind::Symbol(id) => {
                    if !self.symbols.get(id.0).private {
                        symbols.push(key);
                    }
                }
            }
        }
        indices.sort_by_key(|&(index, _)| index);
        indices
            .into_iter()
            .map(|(_, key)| key)
            .chain(strings)
            .chain(symbols)
            .collect()
    }

    /// The first `limit` indices of `object`'s elements.
    pub(crate) fn element_indices(&self, object: ObjectId, limit: usize) -> Vec<u32> {
        let header = self.objects.get(object.0);
        let mut elements = header.elements();
        if header.kind == ObjectKind::Array {
            elements.len = elements.len.min(header.payload);
        }
        let values = self.values.slice(elements).iter().zip(0..);
        values
            .filter(|(value, _)| !value.is_empty())
            .map(|(_, index)| index)
            .take(limit)
            .collect()
    }

    /// Whether `object` has an element or a named property with an index
    /// key.
    fn has_index_property(&self, object: ObjectId) -> bool {
        let header = self.objects.get(object.0);
        let elements = header.elements();
        if self
            .values
            .slice(elements)
            .iter()
            .any(|value| !value.is_empty())
        {
            return true;
        }
        self.shape_entries(header.shape)
            .iter()
            .any(|(key, _, _)| match key.kind() {
                KeyKind::Index(_) => true,
                KeyKind::String(id) => self.strings.get(id.0).array_index != NONE,
                KeyKind::Symbol(_) => false,
            })
    }

    // ---- prototypes and validity cells ----

    /// Mark prototypes immediately for the indexed-write fast path. A
    /// dependency list is useful only once a cache guards this chain.
    pub(crate) fn ensure_prototype(&mut self, mut prototype: ObjectId) {
        loop {
            let header = self.objects.get_mut(prototype.0);
            if header.has(flags::USED_AS_PROTOTYPE) {
                return;
            }
            header.flags |= flags::USED_AS_PROTOTYPE;
            let kind = header.kind;
            if self.holes_writable
                && (kind.is_exotic()
                    || matches!(kind, ObjectKind::Arguments)
                    || self.has_index_property(prototype))
            {
                self.holes_writable = false;
            }
            let Some(parent) = self.prototype_of(prototype) else {
                return;
            };
            prototype = parent;
        }
    }

    /// Stage the missing suffix, then link it to a previously guarded
    /// ancestor. Failure leaves no partial dependency or validity cell.
    fn register_chain(&mut self, prototype: ObjectId, need: &Need) -> Result<(), HeapError> {
        let mut parent = Some(prototype);
        let mut path: Vec<(ObjectId, PrototypeInfo)> = Vec::new();
        while let Some(object) = parent
            && !self.prototypes.contains_key(&object)
        {
            let mut info = PrototypeInfo::default();
            if let Some(&(child, _)) = path.last() {
                info.dependents
                    .try_reserve_exact(1)
                    .map_err(|_| HeapError::OutOfMemory)?;
                info.dependents.push(child);
            }
            path.try_reserve(1).map_err(|_| HeapError::OutOfMemory)?;
            path.push((object, info));
            parent = self.prototype_of(object);
        }
        let Some(&(child, _)) = path.last() else {
            return Ok(());
        };
        let table = MapGrowth::for_more(&self.prototypes, path.len())?;
        let edge = parent.map(|id| {
            let list = &self.prototypes[&id].dependents;
            Growth::for_len(list, list.len() + 1)
        });
        let extra = (path.len() - 1) * size_of::<ObjectId>() + edge.map_or(0, |g| g.bytes);
        if self.gc.limits.max_bytes != usize::MAX
            && table.bytes + extra
                > self
                    .remaining_bytes()
                    .saturating_sub(self.growth_bytes(need))
        {
            return Err(HeapError::OutOfMemory);
        }
        if let (Some(parent), Some(edge)) = (parent, edge) {
            let list = &mut self.prototypes.get_mut(&parent).unwrap().dependents;
            edge.reserve(list)?;
            list.push(child);
        }
        self.dependent_bytes += extra;
        table.apply(&mut self.prototypes);
        self.prototypes.extend(path);
        Ok(())
    }

    fn forget_chain(&mut self, object: ObjectId) {
        if !self.prototypes.contains_key(&object) {
            return;
        }
        let mut work = vec![object];
        while let Some(current) = work.pop() {
            if let Some(info) = self.prototypes.remove(&current) {
                if let Some(cell) = info.cell {
                    self.cells.get_mut(cell.0).valid = false;
                }
                self.dependent_bytes -= info.dependents.capacity() * size_of::<ObjectId>();
                work.extend(info.dependents);
            }
        }
    }

    /// Clears the validity cell of `object` and of every prototype object that
    /// inherits from it.
    pub(crate) fn invalidate(&mut self, object: ObjectId) {
        if self.prototypes.is_empty() {
            return;
        }
        let mut work = vec![object];
        while let Some(current) = work.pop() {
            if let Some(info) = self.prototypes.get_mut(&current) {
                if let Some(cell) = info.cell.take() {
                    self.cells.get_mut(cell.0).valid = false;
                }
                work.extend_from_slice(&info.dependents);
            }
        }
    }

    /// The cell guarding `object`'s prototype chain: valid until any object on
    /// that chain changes. Allocates a fresh cell after an invalidation.
    pub fn validity_cell(&mut self, object: ObjectId) -> Result<ValidityCellId, HeapError> {
        let shape_id = self.objects.get(object.0).shape;
        let shape = self.shapes.get(shape_id.0);
        let Some(prototype) = shape.prototype else {
            return Ok(STATIC_CELL);
        };
        if shape.validity.0 != NONE && self.cells.get(shape.validity.0).valid {
            return Ok(shape.validity);
        }
        let cell = self.chain_cell_keeping(prototype, Value::object(object))?;
        // The object was rooted, so its shape is unchanged.
        self.shapes.get_mut(shape_id.0).validity = cell;
        Ok(cell)
    }

    /// The cell guarding the chain that starts at `prototype`: valid until
    /// `prototype` or any object above it changes. It is the cell
    /// [`Heap::validity_cell`] gives an object whose prototype is `prototype`;
    /// the string-receiver cache uses it for `%String.prototype%`, which no
    /// object inherits from.
    pub fn chain_cell(&mut self, prototype: ObjectId) -> Result<ValidityCellId, HeapError> {
        self.chain_cell_keeping(prototype, Value::UNDEFINED)
    }

    fn chain_cell_keeping(
        &mut self,
        prototype: ObjectId,
        keep: Value,
    ) -> Result<ValidityCellId, HeapError> {
        self.ensure_prototype(prototype);
        if let Some(cell) = self.prototypes.get(&prototype).and_then(|info| info.cell) {
            return Ok(cell);
        }
        let need = Need {
            cells: 1,
            ..Need::default()
        };
        self.safepoint(&need, &[Value::object(prototype), keep])?;
        self.register_chain(prototype, &need)?;
        let cell = ValidityCellId(
            self.cells
                .alloc(ValidityCell { valid: true }, &mut self.gc.room),
        );
        self.prototypes.get_mut(&prototype).unwrap().cell = Some(cell);
        Ok(cell)
    }

    #[inline]
    pub fn cell_is_valid(&self, cell: ValidityCellId) -> bool {
        self.cells.get(cell.0).valid
    }
}
