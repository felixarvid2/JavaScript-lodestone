//! Whole-range work on the element bytes of a typed array: searching,
//! filling, reversing and sorting. Nothing here can run JavaScript; the
//! callers do every observable step first and take the range afterwards.

use alloc::vec::Vec;

use crate::heap::buffer::ElementKind;
use crate::vm::number;

/// What a search looks for among the elements of one kind.
#[derive(Clone, Copy)]
pub(super) enum Needle {
    /// Exactly these element bytes.
    Bytes([u8; 8]),
    /// A zero of either sign (the float kinds).
    Zero,
    /// Any NaN (the float kinds, under `SameValueZero`).
    NaN,
}

impl Needle {
    /// The needle for the Number `value` among `kind` elements, or `None`
    /// when no element compares equal to it. NaN is found when `nan`.
    pub(super) fn number(kind: ElementKind, value: f64, nan: bool) -> Option<Needle> {
        use ElementKind as K;
        if matches!(kind, K::Float16 | K::Float32 | K::Float64) {
            if value.is_nan() {
                return nan.then_some(Needle::NaN);
            }
            if value == 0.0 {
                return Some(Needle::Zero);
            }
        }
        let mut out = [0u8; 8];
        let exact = match kind {
            K::Int8 => integer(value, i64::from(i8::MIN), i64::from(i8::MAX), &mut out),
            K::Uint8 | K::Uint8Clamped => integer(value, 0, i64::from(u8::MAX), &mut out),
            K::Int16 => integer(value, i64::from(i16::MIN), i64::from(i16::MAX), &mut out),
            K::Uint16 => integer(value, 0, i64::from(u16::MAX), &mut out),
            K::Int32 => integer(value, i64::from(i32::MIN), i64::from(i32::MAX), &mut out),
            K::Uint32 => integer(value, 0, i64::from(u32::MAX), &mut out),
            K::Float16 => {
                let bits = number::to_float16_bits(value);
                out[..2].copy_from_slice(&bits.to_le_bytes());
                number::from_float16_bits(bits) == value
            }
            K::Float32 => {
                let narrow = value as f32;
                out[..4].copy_from_slice(&narrow.to_le_bytes());
                f64::from(narrow) == value
            }
            K::Float64 => {
                out = value.to_le_bytes();
                true
            }
            K::BigInt64 | K::BigUint64 => false,
        };
        exact.then_some(Needle::Bytes(out))
    }
}

/// An integer element equal to `value`, little-endian in `out`.
fn integer(value: f64, min: i64, max: i64, out: &mut [u8; 8]) -> bool {
    let int = value as i64;
    *out = int.to_le_bytes();
    int as f64 == value && (min..=max).contains(&int)
}

/// The index of the first (or `last`) element of `bytes` matching `needle`.
pub(super) fn find(kind: ElementKind, bytes: &[u8], needle: Needle, last: bool) -> Option<usize> {
    match kind.size() {
        1 => match needle {
            Needle::Bytes(value) => find_byte(bytes, value[0], last),
            Needle::Zero | Needle::NaN => None,
        },
        2 => find_wide::<2>(kind, bytes, needle, last),
        4 => find_wide::<4>(kind, bytes, needle, last),
        _ => find_wide::<8>(kind, bytes, needle, last),
    }
}

/// A byte search a block at a time.
fn find_byte(bytes: &[u8], byte: u8, last: bool) -> Option<usize> {
    const BLOCK: usize = 128;
    // No early exit inside a block, so the comparisons run a vector at a
    // time.
    let has = |block: &[u8]| {
        block
            .iter()
            .fold(false, |seen, &other| seen | (other == byte))
    };
    if last {
        let block = bytes.rchunks(BLOCK).position(has)?;
        let end = bytes.len() - block * BLOCK;
        let start = end.saturating_sub(BLOCK);
        let at = bytes[start..end].iter().rposition(|&other| other == byte)?;
        Some(start + at)
    } else {
        let start = bytes.chunks(BLOCK).position(has)? * BLOCK;
        let at = bytes[start..].iter().position(|&other| other == byte)?;
        Some(start + at)
    }
}

fn find_wide<const N: usize>(
    kind: ElementKind,
    bytes: &[u8],
    needle: Needle,
    last: bool,
) -> Option<usize> {
    let (elements, _) = bytes.as_chunks::<N>();
    let scan = |matches: &dyn Fn(&[u8; N]) -> bool| {
        if last {
            elements.iter().rposition(matches)
        } else {
            elements.iter().position(matches)
        }
    };
    match needle {
        Needle::Bytes(value) => {
            let value: [u8; N] = value[..N].try_into().expect("an element");
            if last {
                elements.iter().rposition(|element| *element == value)
            } else {
                elements.iter().position(|element| *element == value)
            }
        }
        // Both zeros: every bit clear but perhaps the sign, the top one.
        Needle::Zero => scan(&|element| {
            element[..N - 1].iter().all(|&byte| byte == 0) && element[N - 1] & 0x7f == 0
        }),
        Needle::NaN => scan(&|element| float(kind, element).is_nan()),
    }
}

fn float(kind: ElementKind, bytes: &[u8]) -> f64 {
    let mut raw = [0u8; 8];
    raw[..bytes.len()].copy_from_slice(bytes);
    match kind {
        ElementKind::Float16 => number::from_float16_bits(u16::from_le_bytes([raw[0], raw[1]])),
        ElementKind::Float32 => f64::from(f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]])),
        _ => f64::from_le_bytes(raw),
    }
}

/// Writes the element `value[..size]` over every element of `bytes`.
pub(super) fn fill(bytes: &mut [u8], value: &[u8; 8], size: usize) {
    fn splat<const N: usize>(bytes: &mut [u8], value: &[u8; 8]) {
        let value: [u8; N] = value[..N].try_into().expect("an element");
        bytes.as_chunks_mut::<N>().0.fill(value);
    }
    match size {
        1 => bytes.fill(value[0]),
        2 => splat::<2>(bytes, value),
        4 => splat::<4>(bytes, value),
        _ => splat::<8>(bytes, value),
    }
}

/// Reverses the order of the `size`-byte elements of `bytes`.
pub(super) fn reverse(bytes: &mut [u8], size: usize) {
    match size {
        1 => bytes.reverse(),
        2 => bytes.as_chunks_mut::<2>().0.reverse(),
        4 => bytes.as_chunks_mut::<4>().0.reverse(),
        _ => bytes.as_chunks_mut::<8>().0.reverse(),
    }
}

/// Sorts the elements in the order of `sort` without a comparator: numeric,
/// `-0` before `+0`, NaNs last. Equal elements have equal bytes (NaNs apart,
/// whose payload order no script is promised), so the sort need not be
/// stable.
pub(super) fn sort(kind: ElementKind, bytes: &mut [u8]) {
    fn by<const N: usize, T: Copy>(
        bytes: &mut [u8],
        decode: fn([u8; N]) -> T,
        encode: fn(T) -> [u8; N],
        compare: fn(&T, &T) -> core::cmp::Ordering,
    ) {
        let (elements, _) = bytes.as_chunks_mut::<N>();
        let mut values: Vec<T> = elements.iter().map(|&element| decode(element)).collect();
        values.sort_unstable_by(compare);
        for (element, value) in elements.iter_mut().zip(values) {
            *element = encode(value);
        }
    }
    macro_rules! int {
        ($t:ty) => {
            by(bytes, <$t>::from_le_bytes, <$t>::to_le_bytes, <$t>::cmp)
        };
    }
    macro_rules! float {
        ($t:ty) => {
            by(bytes, <$t>::from_le_bytes, <$t>::to_le_bytes, |a, b| {
                a.is_nan().cmp(&b.is_nan()).then_with(|| a.total_cmp(b))
            })
        };
    }
    use ElementKind as K;
    match kind {
        K::Int8 => int!(i8),
        K::Uint8 | K::Uint8Clamped => bytes.sort_unstable(),
        K::Int16 => int!(i16),
        K::Uint16 => int!(u16),
        K::Int32 => int!(i32),
        K::Uint32 => int!(u32),
        K::BigInt64 => int!(i64),
        K::BigUint64 => int!(u64),
        K::Float16 => by(bytes, u16::from_le_bytes, u16::to_le_bytes, |&a, &b| {
            let (a, b) = (number::from_float16_bits(a), number::from_float16_bits(b));
            a.is_nan().cmp(&b.is_nan()).then_with(|| a.total_cmp(&b))
        }),
        K::Float32 => float!(f32),
        K::Float64 => float!(f64),
    }
}
