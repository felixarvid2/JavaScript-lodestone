//! Typed-array elements: the integer-indexed exotic object's element reads and
//! writes, the element conversions, and the loop's inline paths.

use alloc::vec::Vec;

use super::{Cx, Throw, error, number, ops};
use crate::heap::Heap;
use crate::heap::arena::Arena;
use crate::heap::buffer::{Buffer, ElementKind, Store, View};
use crate::heap::object::{Internal, InternalData};
use crate::value::{ObjectId, Value};
use crate::vm::bigint::Big;
use crate::{KeyKind, PropertyKey};

/// The view record and buffer object of a typed array or `DataView`.
#[inline]
pub(crate) fn view(heap: &Heap, object: ObjectId) -> (View, ObjectId) {
    let internal = heap.internal(object);
    let InternalData::View(view) = internal.data else {
        unreachable!("a view");
    };
    (view, internal.slots[0].as_object().unwrap())
}

#[inline]
pub(crate) fn buffer(heap: &Heap, buffer: ObjectId) -> &Buffer {
    match &heap.internal(buffer).data {
        InternalData::Buffer(buffer) => buffer,
        _ => unreachable!("a buffer"),
    }
}

#[inline]
pub(crate) fn buffer_mut(heap: &mut Heap, buffer: ObjectId) -> &mut Buffer {
    match &mut heap.internal_mut(buffer).data {
        InternalData::Buffer(buffer) => buffer,
        _ => unreachable!("a buffer"),
    }
}

/// Admit a non-empty write after conversions and bounds checks. The
/// backing belongs to the buffer object, so every alias follows the switch.
#[inline]
pub(crate) fn writable<'a>(cx: &'a mut Cx<'_>, id: ObjectId) -> Result<&'a mut Buffer, Throw> {
    check_mutable(cx, id)?;
    if let Some(bytes) = buffer(cx.heap, id).static_bytes() {
        materialize(cx, id, bytes)?;
    }
    Ok(buffer_mut(cx.heap, id))
}

/// The `TypeError` of a write to an immutable buffer.
pub(crate) fn check_mutable(cx: &mut Cx<'_>, id: ObjectId) -> Result<(), Throw> {
    if buffer(cx.heap, id).is_immutable() {
        return Err(error::type_error(cx, "ArrayBuffer is immutable"));
    }
    Ok(())
}

/// Whether the buffer a typed array or `DataView` is over is immutable.
pub(crate) fn immutable(heap: &Heap, object: ObjectId) -> bool {
    buffer(heap, view(heap, object).1).is_immutable()
}

/// The safepoint can move the record. Hold only the static slice across it,
/// and keep the old store intact until the whole allocation has succeeded.
#[cold]
fn materialize(cx: &mut Cx<'_>, id: ObjectId, bytes: &'static [u8]) -> Result<(), Throw> {
    cx.heap
        .charge(bytes.len(), &[Value::object(id)])
        .map_err(|error| error::heap_error(cx, error))?;
    let mut owned = Vec::new();
    owned
        .try_reserve_exact(bytes.len())
        .map_err(|_| error::oom(cx.realm))?;
    owned.extend_from_slice(bytes);
    cx.heap.payloads.resize_buffer(0, owned.capacity());
    buffer_mut(cx.heap, id).store = Store::Owned(owned);
    Ok(())
}

/// The range has already been checked by the caller. An empty write does
/// not need a private copy.
pub(crate) fn write(
    cx: &mut Cx<'_>,
    id: ObjectId,
    offset: usize,
    bytes: &[u8],
) -> Result<(), Throw> {
    if !bytes.is_empty() {
        writable(cx, id)?.write(offset, bytes);
    }
    Ok(())
}

/// A typed array's length, or `None` when it is out of bounds or its
/// buffer is detached (`IsTypedArrayOutOfBounds`).
#[inline]
pub(crate) fn length(heap: &Heap, object: ObjectId) -> Option<usize> {
    let (view, store) = view(heap, object);
    let buffer = buffer(heap, store);
    view.current_length(buffer.len(), buffer.detached, view.kind.size())
}

/// `IsTypedArrayFixedLength(O)`.
pub(crate) fn fixed_length(heap: &Heap, object: ObjectId) -> bool {
    let (view, store) = view(heap, object);
    let buffer = buffer(heap, store);
    view.length.is_some() && (buffer.max.is_none() || buffer.is_shared())
}

/// `CanonicalNumericIndexString` of a key: the number it names, if any.
pub(crate) fn numeric_index(heap: &Heap, key: PropertyKey) -> Option<f64> {
    match key.kind() {
        KeyKind::Index(index) => Some(f64::from(index)),
        KeyKind::Symbol(_) => None,
        KeyKind::String(id) => {
            let record = heap.string(id);
            let repr = record.repr();
            if repr.is_empty() {
                return None;
            }
            let first = repr.unit(0);
            if !(first == u16::from(b'-')
                || first == u16::from(b'I')
                || first == u16::from(b'N')
                || (u16::from(b'0')..=u16::from(b'9')).contains(&first))
            {
                return None;
            }
            let units: Vec<u16> = repr.units().collect();
            if units == "-0".encode_utf16().collect::<Vec<_>>() {
                return Some(-0.0);
            }
            let value = number::parse(&units);
            let text = number::to_string(value);
            (text.encode_utf16().eq(units.iter().copied())).then_some(value)
        }
    }
}

/// `IsValidIntegerIndex(O, index)`: the element position.
#[inline]
pub(crate) fn valid_index(heap: &Heap, object: ObjectId, index: f64) -> Option<usize> {
    if crate::float::fract(index) != 0.0
        || (index == 0.0 && index.is_sign_negative())
        || index < 0.0
    {
        return None;
    }
    let length = length(heap, object)?;
    (index < length as f64).then_some(index as usize)
}

/// Decodes element bytes (little-endian).
#[inline]
pub(crate) fn decode(cx: &mut Cx<'_>, kind: ElementKind, bytes: &[u8]) -> Result<Value, Throw> {
    let mut raw = [0u8; 8];
    raw[..bytes.len()].copy_from_slice(bytes);
    Ok(match kind {
        ElementKind::Int8 => Value::int32(i32::from(raw[0] as i8)),
        ElementKind::Uint8 | ElementKind::Uint8Clamped => Value::int32(i32::from(raw[0])),
        ElementKind::Int16 => Value::int32(i32::from(i16::from_le_bytes([raw[0], raw[1]]))),
        ElementKind::Uint16 => Value::int32(i32::from(u16::from_le_bytes([raw[0], raw[1]]))),
        ElementKind::Int32 => Value::int32(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])),
        ElementKind::Uint32 => number::number(f64::from(u32::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3],
        ]))),
        ElementKind::Float16 => number::number(number::from_float16_bits(u16::from_le_bytes([
            raw[0], raw[1],
        ]))),
        ElementKind::Float32 => Value::number(f64::from(f32::from_le_bytes([
            raw[0], raw[1], raw[2], raw[3],
        ]))),
        ElementKind::Float64 => Value::number(f64::from_le_bytes(raw)),
        ElementKind::BigInt64 => {
            let value = i64::from_le_bytes(raw);
            return alloc_big(cx, Big::from_i64(value));
        }
        ElementKind::BigUint64 => {
            let value = u64::from_le_bytes(raw);
            return alloc_big(cx, Big::from_u64(value));
        }
    })
}

fn alloc_big(cx: &mut Cx<'_>, big: Big) -> Result<Value, Throw> {
    cx.heap
        .alloc_bigint(big.negative, &big.limbs)
        .map(Value::bigint)
        .map_err(|error| error::heap_error(cx, error))
}

/// The low 64 bits of a BigInt, two's complement.
pub(crate) fn bigint_bits(heap: &Heap, value: Value) -> u64 {
    let record = heap.bigint(value.as_bigint().unwrap());
    let low = record.limbs.first().copied().unwrap_or(0);
    if record.negative {
        low.wrapping_neg()
    } else {
        low
    }
}

/// `ToUint8Clamp`.
fn uint8_clamp(value: f64) -> u8 {
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    let floor = crate::float::floor(value);
    let half = floor + 0.5;
    if value < half {
        floor as u8
    } else if value > half {
        floor as u8 + 1
    } else if (floor as u8).is_multiple_of(2) {
        floor as u8
    } else {
        floor as u8 + 1
    }
}

/// Encodes a number (or for the BigInt kinds the 64-bit pattern in
/// `bits`) as element bytes; returns the byte count.
#[inline]
pub(crate) fn encode_number(kind: ElementKind, value: f64, out: &mut [u8; 8]) -> usize {
    match kind {
        ElementKind::Int8 | ElementKind::Uint8 => out[0] = number::to_int32(value) as u8,
        ElementKind::Uint8Clamped => out[0] = uint8_clamp(value),
        ElementKind::Int16 | ElementKind::Uint16 => {
            out[..2].copy_from_slice(&(number::to_int32(value) as u16).to_le_bytes())
        }
        ElementKind::Int32 | ElementKind::Uint32 => {
            out[..4].copy_from_slice(&number::to_int32(value).to_le_bytes())
        }
        ElementKind::Float16 => {
            out[..2].copy_from_slice(&number::to_float16_bits(value).to_le_bytes())
        }
        ElementKind::Float32 => out[..4].copy_from_slice(&(value as f32).to_le_bytes()),
        ElementKind::Float64 => out.copy_from_slice(&value.to_le_bytes()),
        ElementKind::BigInt64 | ElementKind::BigUint64 => unreachable!("a number kind"),
    }
    kind.size()
}

/// Converts `value` for storing in a `kind` element: `ToNumber` or
/// `ToBigInt`, which may run JavaScript. Returns the bytes.
pub(crate) fn convert(cx: &mut Cx<'_>, kind: ElementKind, value: Value) -> Result<[u8; 8], Throw> {
    let mut out = [0u8; 8];
    if kind.is_bigint() {
        let big = crate::builtins::to_bigint(cx, value)?;
        out.copy_from_slice(&bigint_bits(cx.heap, big).to_le_bytes());
    } else {
        let number = ops::to_number(cx, value)?;
        encode_number(kind, number, &mut out);
    }
    Ok(out)
}

/// `TypedArrayGetElement(O, index)`.
pub(crate) fn get_element(
    cx: &mut Cx<'_>,
    object: ObjectId,
    index: f64,
) -> Result<Option<Value>, Throw> {
    let Some(position) = valid_index(cx.heap, object, index) else {
        return Ok(None);
    };
    let (view, store) = view(cx.heap, object);
    let size = view.kind.size();
    let mut bytes = [0u8; 8];
    buffer(cx.heap, store).read(view.byte_offset + position * size, &mut bytes[..size]);
    decode(cx, view.kind, &bytes[..size]).map(Some)
}

/// `TypedArraySetElement(O, index, value)`: converts first, then writes if
/// the index is (still) valid.
pub(crate) fn set_element(
    cx: &mut Cx<'_>,
    object: ObjectId,
    index: f64,
    value: Value,
) -> Result<(), Throw> {
    let (view, store) = view(cx.heap, object);
    let bytes = convert(cx, view.kind, value)?;
    let Some(position) = valid_index(cx.heap, object, index) else {
        return Ok(());
    };
    let size = view.kind.size();
    write(
        cx,
        store,
        view.byte_offset + position * size,
        &bytes[..size],
    )
}

// ---- the loop's inline paths ----

/// The fast paths borrow no register storage and perform no allocation or
/// JavaScript call. The loop can keep its register window across a hit.
/// `a[i]` for the typed array of record `internal` and an int32 index: the
/// element, or `None` to
/// take the slow path (BigInt kinds, out-of-range or detached reads, which
/// give `undefined` there).
#[inline(always)]
pub(crate) fn fast_get(internals: &Arena<Internal>, internal: u32, index: u32) -> Option<Value> {
    let InternalData::View(view) = &internals.get(internal).data else {
        return None;
    };
    if index >= view.fixed {
        return None;
    }
    let InternalData::Buffer(store) = &internals.get(view.store).data else {
        unreachable!("a buffer");
    };
    let bytes = store.owned_slice()?;
    let index = index as usize;
    Some(match view.kind {
        ElementKind::Uint8 | ElementKind::Uint8Clamped => {
            let [byte] = element(bytes, view, index)?;
            Value::int32(i32::from(byte))
        }
        ElementKind::Int8 => {
            Value::int32(i32::from(i8::from_le_bytes(element(bytes, view, index)?)))
        }
        ElementKind::Int16 => {
            Value::int32(i32::from(i16::from_le_bytes(element(bytes, view, index)?)))
        }
        ElementKind::Uint16 => {
            Value::int32(i32::from(u16::from_le_bytes(element(bytes, view, index)?)))
        }
        ElementKind::Int32 => Value::int32(i32::from_le_bytes(element(bytes, view, index)?)),
        ElementKind::Uint32 => {
            let value = u32::from_le_bytes(element(bytes, view, index)?);
            match i32::try_from(value) {
                Ok(int) => Value::int32(int),
                Err(_) => Value::number(f64::from(value)),
            }
        }
        ElementKind::Float32 => {
            Value::number(f64::from(f32::from_le_bytes(element(bytes, view, index)?)))
        }
        ElementKind::Float64 => Value::number(f64::from_le_bytes(element(bytes, view, index)?)),
        ElementKind::Float16 => number::number(number::from_float16_bits(u16::from_le_bytes(
            element(bytes, view, index)?,
        ))),
        ElementKind::BigInt64 | ElementKind::BigUint64 => return None,
    })
}

/// [`fast_get`] for a native that has the typed array at hand.
#[inline]
pub(crate) fn fast_element(heap: &Heap, object: ObjectId, index: usize) -> Option<Value> {
    let index = u32::try_from(index).ok()?;
    fast_get(&heap.payloads.internals, heap.header(object).payload, index)
}

/// [`fast_set`] for a native that has the typed array at hand.
#[inline]
pub(crate) fn fast_store(heap: &mut Heap, object: ObjectId, index: usize, value: Value) -> bool {
    let Ok(index) = u32::try_from(index) else {
        return false;
    };
    let internal = heap.header(object).payload;
    fast_set(&mut heap.payloads.internals, internal, index, value)
}

/// The `N` bytes of element `index` of a view with `N`-byte elements.
#[inline(always)]
fn element<const N: usize>(bytes: &[u8], view: &View, index: usize) -> Option<[u8; N]> {
    bytes
        .get(view.byte_offset + index * N..)?
        .first_chunk()
        .copied()
}

/// [`element`] for writing.
#[inline(always)]
fn element_mut<'a, const N: usize>(
    bytes: &'a mut [u8],
    view: &View,
    index: usize,
) -> Option<&'a mut [u8; N]> {
    bytes
        .get_mut(view.byte_offset + index * N..)?
        .first_chunk_mut()
}

/// `a[i] = v` for a typed array, an int32 index and a number: whether it
/// was done (otherwise the slow path converts and writes).
#[inline(always)]
pub(crate) fn fast_set(
    internals: &mut Arena<Internal>,
    internal: u32,
    index: u32,
    value: Value,
) -> bool {
    let InternalData::View(view) = internals.get(internal).data else {
        return false;
    };
    if index >= view.fixed {
        return false;
    }
    let InternalData::Buffer(buffer) = &mut internals.get_mut(view.store).data else {
        unreachable!("a buffer");
    };
    // Shared bytes need atomic writes. A borrowed asset needs the slow path
    // to check the index before it can allocate a private copy.
    let Some(bytes) = buffer.owned_slice_mut() else {
        return false;
    };
    let index = index as usize;
    // A detached buffer has no bytes: the slow path drops the write.
    let done = match view.kind {
        ElementKind::Float32 | ElementKind::Float64 | ElementKind::Float16 => {
            let Some(number) = value.as_f64() else {
                return false;
            };
            match view.kind {
                ElementKind::Float32 => {
                    element_mut(bytes, &view, index).map(|at| *at = (number as f32).to_le_bytes())
                }
                ElementKind::Float64 => {
                    element_mut(bytes, &view, index).map(|at| *at = number.to_le_bytes())
                }
                _ => element_mut(bytes, &view, index)
                    .map(|at| *at = number::to_float16_bits(number).to_le_bytes()),
            }
        }
        ElementKind::Uint8Clamped => {
            let byte = match (value.as_int32(), value.as_f64()) {
                (Some(int), _) => int.clamp(0, 255) as u8,
                (None, Some(number)) => uint8_clamp(number),
                _ => return false,
            };
            element_mut(bytes, &view, index).map(|at| *at = [byte])
        }
        ElementKind::BigInt64 | ElementKind::BigUint64 => None,
        _ => {
            let int = match value.as_int32() {
                Some(int) => int,
                None => match value.as_f64() {
                    Some(number) => number::to_int32(number),
                    None => return false,
                },
            };
            match view.kind {
                ElementKind::Uint8 | ElementKind::Int8 => {
                    element_mut(bytes, &view, index).map(|at| *at = [int as u8])
                }
                ElementKind::Int16 | ElementKind::Uint16 => {
                    element_mut(bytes, &view, index).map(|at| *at = (int as u16).to_le_bytes())
                }
                _ => element_mut(bytes, &view, index).map(|at| *at = int.to_le_bytes()),
            }
        }
    };
    done.is_some()
}
