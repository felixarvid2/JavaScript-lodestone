//! The code of recent `eval` and `Function` sources, so that running the
//! same source again does not compile it again. An entry holds the root
//! function as compiled, which nothing runs or changes: each use makes a new
//! closure over its bytecode. A collection drops what was not run again since
//! the one before.

use alloc::{boxed::Box, vec::Vec};

use crate::value::{ObjectId, Value};

/// The longest source kept, in code units.
const MAX_SOURCE: usize = 4096;
/// The most sources kept.
const MAX_ENTRIES: usize = 32;

struct Entry {
    realm: u32,
    /// The kind of compilation and its scope descriptor.
    kind: Box<[u8]>,
    source: Box<[u16]>,
    function: ObjectId,
    used: bool,
}

#[derive(Default)]
pub(crate) struct Compiled {
    entries: Vec<Entry>,
}

impl Compiled {
    /// Whether the code of `source` can serve again. A template literal
    /// cannot: each parse of one has its own template object.
    pub(crate) fn keeps(source: &[u16]) -> bool {
        source.len() <= MAX_SOURCE && !source.contains(&u16::from(b'`'))
    }

    pub(crate) fn get(&mut self, realm: u32, kind: &[u8], source: &[u16]) -> Option<ObjectId> {
        let entry = self.entries.iter_mut().find(|entry| {
            entry.realm == realm && *entry.source == *source && *entry.kind == *kind
        })?;
        entry.used = true;
        Some(entry.function)
    }

    pub(crate) fn insert(&mut self, realm: u32, kind: &[u8], source: &[u16], function: ObjectId) {
        if self.entries.len() == MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            realm,
            kind: kind.into(),
            source: source.into(),
            function,
            // Kept past a collection only once it has been used again.
            used: false,
        });
    }

    /// Before a collection marks.
    pub(crate) fn age(&mut self) {
        self.entries
            .retain_mut(|entry| core::mem::take(&mut entry.used));
    }

    pub(crate) fn roots(&self) -> impl Iterator<Item = Value> {
        self.entries
            .iter()
            .map(|entry| Value::object(entry.function))
    }
}
