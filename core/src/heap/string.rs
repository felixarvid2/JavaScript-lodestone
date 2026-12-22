//! String records: flat, or a rope.
//!
//! The flat representation is canonical: a string whose code units all fit
//! in one byte is always `OneByte`, so two records with equal content have
//! equal representations. A rope is a concatenation of two strings that
//! flattens on the first use of its units ([`super::Heap::string`]); its
//! length and width are known without flattening.

use alloc::{boxed::Box, rc::Rc, string::String, vec::Vec};
use core::cell::{Cell, OnceCell};
use core::ops::Deref;

use super::arena::Record;
use super::object::NONE;
use super::{Heap, HeapError, Need};
use crate::value::{StringId, Value};

/// Flat Latin-1 bytes. Builtin names and firmware strings already have
/// permanent storage. A run-time byte slice is copied on construction.
#[derive(Clone, Debug, Eq)]
pub enum Latin1 {
    /// Up to [`SHORT`] bytes, in the record itself.
    Short {
        len: u8,
        bytes: [u8; SHORT],
    },
    /// More than that.
    Owned(Box<[u8]>),
    Static(&'static [u8]),
    /// Shared with the embedder ([`super::Heap::share_latin1`]).
    Shared(Rc<[u8]>),
    /// Part or all of what several strings share ([`super::Heap::slice_string`]).
    Slice {
        base: Rc<SliceBase>,
        start: u32,
        len: u32,
    },
}

/// The longest string kept in its record: what fits beside the tag in the space the other
/// representations need. Most strings a page makes are this short, and need no allocation.
pub const SHORT: usize = 22;

/// The units a string shares with the strings cut from it. They count
/// toward the heap cap until the last of those is freed.
#[derive(Debug, PartialEq, Eq)]
pub struct SliceBase {
    bytes: Latin1,
    counter: Rc<Cell<usize>>,
}

impl SliceBase {
    fn new(bytes: Latin1, counter: &Rc<Cell<usize>>) -> Rc<Self> {
        counter.set(counter.get() + bytes.len());
        Rc::new(SliceBase {
            bytes,
            counter: Rc::clone(counter),
        })
    }
}

impl Drop for SliceBase {
    fn drop(&mut self) {
        self.counter.set(self.counter.get() - self.bytes.len());
    }
}

/// Shorter substrings are copied.
pub(crate) const SHORTEST_SLICE: usize = 1024;

/// A slice keeps at most this many times its own length alive.
const SLICE_SHARE: usize = 8;

impl Latin1 {
    /// `bytes` in the record, if they fit.
    #[inline]
    fn short(bytes: &[u8]) -> Option<Self> {
        let mut out = [0; SHORT];
        out.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(Self::Short {
            len: bytes.len() as u8,
            bytes: out,
        })
    }
}

/// Short text being put together: at most `N` bytes, on the stack.
pub(crate) struct Joined<const N: usize> {
    len: usize,
    bytes: [u8; N],
}

impl<const N: usize> Joined<N> {
    pub(crate) const fn new() -> Self {
        Joined {
            len: 0,
            bytes: [0; N],
        }
    }

    /// Appends `part`, which fits.
    #[inline]
    pub(crate) fn push(&mut self, part: &[u8]) {
        self.bytes[self.len..self.len + part.len()].copy_from_slice(part);
        self.len += part.len();
    }

    #[inline]
    pub(crate) fn repr(&self) -> StringRepr {
        StringRepr::OneByte(self.bytes[..self.len].into())
    }
}

impl Deref for Latin1 {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            Self::Short { len, bytes } => &bytes[..usize::from(*len).min(SHORT)],
            Self::Owned(bytes) => bytes,
            Self::Static(bytes) => bytes,
            Self::Shared(bytes) => bytes,
            Self::Slice { base, start, len } => {
                &base.bytes[*start as usize..*start as usize + *len as usize]
            }
        }
    }
}

impl PartialEq for Latin1 {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl From<&[u8]> for Latin1 {
    #[inline]
    fn from(bytes: &[u8]) -> Self {
        Self::short(bytes).unwrap_or_else(|| Self::Owned(bytes.into()))
    }
}

impl From<Vec<u8>> for Latin1 {
    fn from(bytes: Vec<u8>) -> Self {
        Self::short(&bytes).unwrap_or_else(|| Self::Owned(bytes.into()))
    }
}

impl From<Box<[u8]>> for Latin1 {
    fn from(bytes: Box<[u8]>) -> Self {
        Self::short(&bytes).unwrap_or(Self::Owned(bytes))
    }
}

#[derive(Clone, Debug)]
pub enum StringRepr {
    OneByte(Latin1),
    TwoByte(Box<[u16]>),
    /// Part or all of what several strings share, some of it wide.
    TwoByteSlice {
        base: Rc<WideBase>,
        start: u32,
        len: u32,
    },
}

/// The units of a string, however it holds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitSlice<'a> {
    OneByte(&'a [u8]),
    TwoByte(&'a [u16]),
}

impl PartialEq for StringRepr {
    fn eq(&self, other: &Self) -> bool {
        self.view() == other.view()
    }
}

impl Eq for StringRepr {}

/// [`SliceBase`] for a two-byte string.
#[derive(Debug)]
pub struct WideBase {
    units: Box<[u16]>,
    /// Where the units after the last wide one start.
    narrow_from: usize,
    /// Those units in one byte each, once a string is cut from them: a
    /// single dash or quote in a source text does not make every string
    /// that follows it a copy.
    narrow: OnceCell<Rc<SliceBase>>,
    counter: Rc<Cell<usize>>,
}

impl WideBase {
    fn new(units: Box<[u16]>, counter: &Rc<Cell<usize>>) -> Rc<Self> {
        counter.set(counter.get() + units.len() * 2);
        Rc::new(WideBase {
            narrow_from: units
                .iter()
                .rposition(|&unit| unit > 0xFF)
                .map_or(0, |last| last + 1),
            units,
            narrow: OnceCell::new(),
            counter: Rc::clone(counter),
        })
    }

    /// The units `start..end`, sharing storage; `None` for a part before the
    /// last wide unit with no wide unit of its own.
    fn slice(self: &Rc<Self>, start: usize, end: usize) -> Option<StringRepr> {
        let len = (end - start) as u32;
        if start >= self.narrow_from {
            let base = self.narrow.get_or_init(|| {
                let narrow: Vec<u8> = self.units[self.narrow_from..]
                    .iter()
                    .map(|&unit| unit as u8)
                    .collect();
                SliceBase::new(narrow.into(), &self.counter)
            });
            return Some(StringRepr::OneByte(Latin1::Slice {
                base: Rc::clone(base),
                start: (start - self.narrow_from) as u32,
                len,
            }));
        }
        let wide =
            end >= self.narrow_from || self.units[start..end].iter().any(|&unit| unit > 0xFF);
        wide.then(|| StringRepr::TwoByteSlice {
            base: Rc::clone(self),
            start: start as u32,
            len,
        })
    }
}

impl Drop for WideBase {
    fn drop(&mut self) {
        self.counter.set(self.counter.get() - self.units.len() * 2);
    }
}

impl StringRepr {
    pub fn from_static(text: &'static str) -> StringRepr {
        if text.is_ascii() {
            StringRepr::OneByte(Latin1::Static(text.as_bytes()))
        } else {
            Self::from_text(text)
        }
    }

    pub fn from_text(text: &str) -> StringRepr {
        if text.is_ascii() {
            return StringRepr::OneByte(text.as_bytes().into());
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        StringRepr::from_units(&units)
    }

    pub fn from_units(units: &[u16]) -> StringRepr {
        if units.iter().all(|&unit| unit <= 0xFF) {
            if units.len() <= SHORT {
                let mut bytes = [0; SHORT];
                for (byte, &unit) in bytes.iter_mut().zip(units) {
                    *byte = unit as u8;
                }
                return StringRepr::OneByte(Latin1::Short {
                    len: units.len() as u8,
                    bytes,
                });
            }
            StringRepr::OneByte(Latin1::Owned(
                units.iter().map(|&unit| unit as u8).collect(),
            ))
        } else {
            StringRepr::TwoByte(units.into())
        }
    }

    #[inline]
    pub fn view(&self) -> UnitSlice<'_> {
        match self {
            StringRepr::OneByte(bytes) => UnitSlice::OneByte(bytes),
            StringRepr::TwoByte(units) => UnitSlice::TwoByte(units),
            StringRepr::TwoByteSlice { base, start, len } => {
                UnitSlice::TwoByte(&base.units[*start as usize..*start as usize + *len as usize])
            }
        }
    }

    pub fn len(&self) -> usize {
        match self.view() {
            UnitSlice::OneByte(bytes) => bytes.len(),
            UnitSlice::TwoByte(units) => units.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn unit(&self, index: usize) -> u16 {
        match self.view() {
            UnitSlice::OneByte(bytes) => u16::from(bytes[index]),
            UnitSlice::TwoByte(units) => units[index],
        }
    }

    pub fn units(&self) -> impl Iterator<Item = u16> + '_ {
        let view = self.view();
        (0..self.len()).map(move |index| match view {
            UnitSlice::OneByte(bytes) => u16::from(bytes[index]),
            UnitSlice::TwoByte(units) => units[index],
        })
    }

    pub fn content_bytes(&self) -> usize {
        match self.view() {
            UnitSlice::OneByte(bytes) => bytes.len(),
            UnitSlice::TwoByte(units) => units.len() * 2,
        }
    }

    /// Payload to admit and charge to the arena, excluding read-only data.
    pub(super) fn owned_bytes(&self) -> usize {
        match self {
            Self::OneByte(Latin1::Owned(bytes)) => bytes.len(),
            Self::OneByte(Latin1::Shared(bytes)) => bytes.len(),
            Self::OneByte(Latin1::Short { .. } | Latin1::Static(_) | Latin1::Slice { .. }) => 0,
            Self::TwoByte(units) => core::mem::size_of_val(&**units),
            Self::TwoByteSlice { .. } => 0,
        }
    }

    /// Lossy conversion for diagnostics and tests.
    pub fn to_rust_string(&self) -> String {
        match self.view() {
            UnitSlice::OneByte(bytes) => bytes.iter().map(|&byte| char::from(byte)).collect(),
            UnitSlice::TwoByte(units) => String::from_utf16_lossy(units),
        }
    }

    /// The canonical array index (`0 ..= 2^32 - 2`) this string spells, if any.
    pub fn array_index(&self) -> Option<u32> {
        array_index(self.len(), self.units())
    }

    pub fn content_hash(&self) -> u32 {
        content_hash(self.units())
    }
}

/// The canonical array index (`0 ..= 2^32 - 2`) that `len` units spell, if any.
pub fn array_index(len: usize, mut units: impl Iterator<Item = u16>) -> Option<u32> {
    if len == 0 || len > 10 {
        return None;
    }
    let first = units.next()?;
    if first == u16::from(b'0') {
        return (len == 1).then_some(0);
    }
    let mut value: u64 = 0;
    for unit in core::iter::once(first).chain(units) {
        let digit = unit
            .checked_sub(u16::from(b'0'))
            .filter(|digit| *digit <= 9)?;
        value = value * 10 + u64::from(digit);
    }
    (value < u64::from(u32::MAX)).then_some(value as u32)
}

/// Never 0, which stands for a hash not computed yet.
pub fn content_hash(units: impl Iterator<Item = u16>) -> u32 {
    let mut hash: u32 = 0x811C_9DC5;
    for unit in units {
        hash = (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193);
    }
    hash.max(1)
}

/// What keeps an atom alive besides its holders.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AtomKeep {
    /// Nothing: it lives while a value, shape or unit names it.
    Weak,
    /// On `Heap::held_atoms`, until its compilation ends
    /// ([`super::AtomMode::Hold`]).
    Held,
    /// The heap's lifetime ([`super::AtomMode::Pin`]).
    Pinned,
}

pub struct StringRecord {
    /// The units; unset while the record is an unflattened rope (whose
    /// halves are in `Heap::ropes`).
    flat: OnceCell<StringRepr>,
    len: u32,
    one_byte: bool,
    pub(super) born_rope: bool,
    /// Computed on first use; 0 means not yet computed.
    hash: Cell<u32>,
    pub is_atom: bool,
    /// What keeps an atom alive besides its holders.
    pub keep: AtomKeep,
    /// For atoms spelling an array index too large for an immediate
    /// `PropertyKey`: that index, else [`NONE`].
    pub array_index: u32,
}

const _: () = assert!(size_of::<StringRecord>() <= 40);

impl StringRecord {
    pub fn new(repr: StringRepr) -> Self {
        let len = repr.len() as u32;
        let one_byte = matches!(repr, StringRepr::OneByte(_));
        StringRecord {
            flat: OnceCell::from(repr),
            len,
            one_byte,
            born_rope: false,
            hash: Cell::new(0),
            is_atom: false,
            keep: AtomKeep::Weak,
            array_index: NONE,
        }
    }

    /// A rope `len` units long; the heap records its halves.
    pub fn rope(len: u32, one_byte: bool) -> Self {
        StringRecord {
            flat: OnceCell::new(),
            len,
            one_byte,
            born_rope: true,
            hash: Cell::new(0),
            is_atom: false,
            keep: AtomKeep::Weak,
            array_index: NONE,
        }
    }

    /// The units. A rope reached through [`super::Heap::string`] is flat.
    #[inline]
    pub fn repr(&self) -> &StringRepr {
        self.flat.get().expect("a flattened string")
    }

    pub(crate) fn flat(&self) -> Option<&StringRepr> {
        self.flat.get()
    }

    pub(crate) fn set_flat(&self, repr: StringRepr) {
        let _ = self.flat.set(repr);
    }

    /// The Latin-1 units as a shared allocation, which the record then uses
    /// too; `None` for a two-byte string.
    pub(super) fn share_latin1(&mut self) -> Option<Rc<[u8]>> {
        let Some(StringRepr::OneByte(bytes)) = self.flat.get_mut() else {
            return None;
        };
        if let Latin1::Shared(shared) = bytes {
            return Some(Rc::clone(shared));
        }
        if let Latin1::Slice { base, len, .. } = bytes
            && *len as usize == base.bytes.len()
            && let Latin1::Shared(shared) = &base.bytes
        {
            return Some(Rc::clone(shared));
        }
        let shared: Rc<[u8]> = Rc::from(&**bytes);
        if matches!(bytes, Latin1::Short { .. } | Latin1::Owned(_)) {
            *bytes = Latin1::Shared(Rc::clone(&shared));
        }
        Some(shared)
    }

    /// The units `start..end` without copying them; the record then shares
    /// its own. `None` when a copy is better.
    fn slice(&mut self, start: usize, end: usize, counter: &Rc<Cell<usize>>) -> Option<StringRepr> {
        let len = end - start;
        let bytes = match self.flat.get_mut()? {
            StringRepr::OneByte(bytes) => bytes,
            repr => {
                let whole = match &*repr {
                    StringRepr::TwoByteSlice { base, .. } => base.units.len(),
                    repr => repr.len(),
                };
                if len < whole.div_ceil(SLICE_SHARE) {
                    return None;
                }
                if let StringRepr::TwoByte(units) = repr {
                    *repr = StringRepr::TwoByteSlice {
                        base: WideBase::new(core::mem::take(units), counter),
                        start: 0,
                        len: whole as u32,
                    };
                }
                let StringRepr::TwoByteSlice {
                    base, start: from, ..
                } = repr
                else {
                    unreachable!("shared above");
                };
                let from = *from as usize;
                return base.slice(from + start, from + end);
            }
        };
        let whole = match bytes {
            Latin1::Static(bytes) => {
                return Some(StringRepr::OneByte(Latin1::Static(&bytes[start..end])));
            }
            Latin1::Slice { base, .. } => base.bytes.len(),
            _ => bytes.len(),
        };
        if len < whole.div_ceil(SLICE_SHARE) {
            return None;
        }
        if let Latin1::Owned(_) | Latin1::Shared(_) = bytes {
            let owned = core::mem::replace(bytes, Latin1::Static(&[]));
            *bytes = Latin1::Slice {
                len: whole as u32,
                base: SliceBase::new(owned, counter),
                start: 0,
            };
        }
        let Latin1::Slice {
            base, start: from, ..
        } = bytes
        else {
            unreachable!("shared above");
        };
        Some(StringRepr::OneByte(Latin1::Slice {
            base: Rc::clone(base),
            start: *from + start as u32,
            len: len as u32,
        }))
    }

    pub(super) fn deferred_bytes(&self) -> u64 {
        if self.flat.get().is_none() {
            u64::from(self.len) * if self.one_byte { 1 } else { 2 }
        } else {
            0
        }
    }

    /// The bytes a flattened rope holds, which the heap counts (the arena
    /// counted the rope as empty).
    pub(crate) fn flattened_rope_bytes(&self) -> usize {
        match self.flat.get() {
            Some(flat) if self.born_rope => flat.owned_bytes(),
            _ => 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn is_one_byte(&self) -> bool {
        self.one_byte
    }

    pub fn hash(&self) -> u32 {
        let cached = self.hash.get();
        if cached != 0 {
            return cached;
        }
        let hash = self.repr().content_hash();
        self.hash.set(hash);
        hash
    }
}

impl Record for StringRecord {
    fn vacant() -> Self {
        // Vacant slots are never traced. An empty cell owns no payload.
        Self::rope(0, true)
    }

    fn extra_bytes(&self) -> usize {
        match self.flat.get() {
            Some(flat) if !self.born_rope => flat.owned_bytes(),
            _ => 0,
        }
    }
}

impl StringRecord {
    /// What the arena counts for the record beyond its own size.
    pub(super) fn arena_bytes(&self) -> usize {
        self.extra_bytes()
    }
}

impl Heap {
    /// The units `start..end` of `id` as a representation that shares them,
    /// where that is better than a copy.
    pub(crate) fn slice_string(
        &mut self,
        id: StringId,
        start: usize,
        end: usize,
    ) -> Option<StringRepr> {
        if end - start < SHORTEST_SLICE {
            return None;
        }
        self.string(id);
        let record = self.strings.get_mut(id.0);
        let (own, rope) = (record.extra_bytes(), record.flattened_rope_bytes());
        let slice = record.slice(start, end, &self.sliced_bytes);
        let (own_after, rope_after) = (record.extra_bytes(), record.flattened_rope_bytes());
        self.strings.adjust_extra(own, own_after);
        self.rope_bytes
            .set(self.rope_bytes.get() - rope + rope_after);
        slice
    }

    /// Join the given numbers of units, repeating each nonempty input as
    /// needed. Admit the final representation before allocating a buffer.
    pub(crate) fn join_strings<const N: usize>(
        &mut self,
        parts: [(StringId, usize); N],
    ) -> Result<StringId, HeapError> {
        let len = parts.iter().map(|&(_, count)| count).sum::<usize>();
        let one_byte = parts.iter().all(|&(id, count)| {
            self.string_is_one_byte(id)
                || (count < self.string_len(id)
                    && self.string(id).repr().units().take(count).all(|u| u <= 255))
        });
        let need = Need {
            strings: 1,
            extra: if one_byte {
                len
            } else {
                len.checked_mul(2).ok_or(HeapError::OutOfMemory)?
            },
            ..Need::default()
        };
        self.safepoint(&need, &parts.map(|(id, _)| Value::string(id)))?;
        let repr = if one_byte {
            StringRepr::OneByte(self.join_units(&parts, len, |u| u as u8)?.into())
        } else {
            StringRepr::TwoByte(self.join_units(&parts, len, |u| u)?)
        };
        Ok(StringId(
            self.strings
                .alloc(StringRecord::new(repr), &mut self.gc.room),
        ))
    }

    fn join_units<T: Copy>(
        &self,
        parts: &[(StringId, usize)],
        len: usize,
        convert: impl Fn(u16) -> T,
    ) -> Result<Box<[T]>, HeapError> {
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| HeapError::OutOfMemory)?;
        for &(id, count) in parts {
            let start = out.len();
            let source = self.string(id).repr();
            debug_assert!(count == 0 || !source.is_empty());
            out.extend(source.units().take(count).map(&convert));
            // Double the prefix already written, then copy the last fraction.
            while out.len() < start + count {
                let n = (out.len() - start).min(start + count - out.len());
                out.extend_from_within(start..start + n);
            }
        }
        Ok(out.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_does_not_change_string_or_atom_identity() {
        const TEXT: &str = "readOnlyName";
        let borrowed = StringRepr::from_static(TEXT);
        let owned = StringRepr::from_text(TEXT);
        assert_eq!(borrowed, owned);
        assert_eq!(borrowed.content_hash(), owned.content_hash());
        assert_eq!(borrowed.content_bytes(), TEXT.len());
        assert_eq!(StringRecord::new(borrowed).extra_bytes(), 0);
        // A short text is in the record, a longer one beside it.
        assert_eq!(StringRecord::new(owned).extra_bytes(), 0);
        for size in [0, SHORT, SHORT + 1, 100] {
            let text = "x".repeat(size);
            let (short, repr) = (size <= SHORT, StringRepr::from_text(&text));
            assert_eq!(repr.content_bytes(), size);
            assert_eq!(
                repr.content_hash(),
                StringRepr::TwoByte(alloc::vec![120; size].into()).content_hash()
            );
            let extra = if short { 0 } else { size };
            assert_eq!(StringRecord::new(repr).extra_bytes(), extra);
        }
        for text in ["café", "音乐", "🎼"] {
            assert_eq!(StringRepr::from_static(text), StringRepr::from_text(text));
        }
        let mut heap = Heap::default();
        let atom = heap.intern_static(TEXT).unwrap();
        heap.roots().push(Value::string(atom));
        assert_eq!(heap.intern(TEXT), Ok(atom));
        assert_eq!(heap.intern_latin1(TEXT.as_bytes()), Ok(atom));
        let rope = heap.alloc_rope(atom, atom).unwrap();
        heap.roots().push(Value::string(rope));
        heap.collect();
        assert_eq!(heap.string_text(rope), TEXT.repeat(2));
        heap.collect(); // Discard the two halves of the now-flat rope.
        heap.verify();
    }

    #[test]
    fn a_static_payload_needs_only_room_for_its_record() {
        static BYTES: &[u8; 8192] = &[b'a'; 8192];
        let mut heap = Heap::default();
        heap.gc_mut().limits.max_bytes = heap.bytes() + 1024;
        let owned = StringRepr::OneByte(BYTES.as_slice().into());
        assert_eq!(heap.alloc_string_repr(owned), Err(HeapError::OutOfMemory));
        let borrowed = StringRepr::OneByte(Latin1::Static(BYTES));
        let id = heap.alloc_string_repr(borrowed).unwrap();
        assert_eq!(heap.string_len(id), BYTES.len());
        assert!(heap.bytes() <= heap.gc().limits.max_bytes);
    }

    #[test]
    fn representation_is_canonical() {
        assert_eq!(
            StringRepr::from_text("abc"),
            StringRepr::OneByte(b"abc".to_vec().into())
        );
        assert_eq!(
            StringRepr::from_text("caf\u{e9}"),
            StringRepr::from_units(&[99, 97, 102, 0xE9])
        );
        assert!(matches!(
            StringRepr::from_text("\u{3b1}"),
            StringRepr::TwoByte(_)
        ));
        assert_eq!(StringRepr::from_text("\u{1F600}").len(), 2);
        assert_eq!(
            StringRepr::from_text("\u{3b1}x").to_rust_string(),
            "\u{3b1}x"
        );
    }

    #[test]
    fn array_index_is_canonical_u32_below_max() {
        let index = |text: &str| StringRepr::from_text(text).array_index();
        assert_eq!(index("0"), Some(0));
        assert_eq!(index("10"), Some(10));
        assert_eq!(index("4294967294"), Some(u32::MAX - 1));
        assert_eq!(index("4294967295"), None);
        assert_eq!(index("01"), None);
        assert_eq!(index(""), None);
        assert_eq!(index("-1"), None);
        assert_eq!(index("99999999999"), None);
    }
}
