//! The loop's slow paths: type conversions and the operators past their
//! `Int32` and double fast paths. Each takes its operands as values that are
//! still in their registers (so rooted) and roots any intermediate it holds
//! across a second allocation or a call back into JavaScript.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::cmp::Ordering;

use super::bigint::{Big, BigError, qjs};
use super::error;
use super::number;
use super::property;
use super::{Cx, Throw};
use crate::heap::Heap;
use crate::heap::atom::PropertyKey;
use crate::heap::object::{NONE, flags};
use crate::heap::string::{Joined, StringRepr, UnitSlice};
use crate::runtime::Names;
use crate::value::{Kind, ObjectId, StringId, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

/// Runs `body` with the root stack restored afterwards.
#[inline]
fn scoped<T>(cx: &mut Cx<'_>, body: impl FnOnce(&mut Cx<'_>) -> T) -> T {
    let mark = cx.heap.roots().mark();
    let result = body(cx);
    cx.heap.roots().truncate(mark);
    result
}

#[inline]
fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

pub(crate) fn heap_error(cx: &Cx<'_>, error: crate::HeapError) -> Throw {
    error::heap_error(cx, error)
}

// ---- predicates ----

#[inline]
pub(crate) fn is_callable(heap: &Heap, value: Value) -> bool {
    value
        .as_object()
        .is_some_and(|object| heap.header(object).has(flags::CALLABLE))
}

#[inline(never)]
pub(crate) fn to_boolean(heap: &Heap, value: Value) -> bool {
    match value.kind() {
        Kind::Bool => value == Value::TRUE,
        Kind::Int32 => value.as_int32() != Some(0),
        Kind::Number => {
            let number = value.as_f64().unwrap();
            number != 0.0 && !number.is_nan()
        }
        Kind::Undefined | Kind::Null | Kind::Empty => false,
        Kind::String => heap.string_len(value.as_string().unwrap()) != 0,
        Kind::BigInt => !heap.bigint(value.as_bigint().unwrap()).limbs.is_empty(),
        Kind::Object => !is_html_dda(heap, value),
        Kind::Symbol => true,
    }
}

/// Whether `value` is Test262's `IsHTMLDDA` object.
#[inline]
pub(crate) fn is_html_dda(heap: &Heap, value: Value) -> bool {
    heap.html_dda
        && value.as_object().is_some_and(|object| {
            heap.object_kind(object) == crate::ObjectKind::Builtin
                && heap.internal_tag(object) == crate::heap::object::InternalTag::HtmlDda
        })
}

/// Whether `typeof value` is the [`TypeName`] numbered `name`.
///
/// [`TypeName`]: crate::bytecode::TypeName
pub(crate) fn type_is(heap: &Heap, value: Value, name: i16) -> bool {
    use crate::bytecode::TypeName;
    let is = match value.kind() {
        Kind::Number | Kind::Int32 => TypeName::Number,
        Kind::Bool => TypeName::Boolean,
        Kind::Undefined | Kind::Empty => TypeName::Undefined,
        Kind::Null => TypeName::Object,
        Kind::String => TypeName::String,
        Kind::Symbol => TypeName::Symbol,
        Kind::BigInt => TypeName::BigInt,
        Kind::Object if is_html_dda(heap, value) => TypeName::Undefined,
        Kind::Object if is_callable(heap, value) => TypeName::Function,
        Kind::Object => TypeName::Object,
    };
    is as i16 == name
}

#[inline(never)]
pub(crate) fn type_of(cx: &Cx<'_>, value: Value) -> Value {
    let names = &cx.realm.names;
    let name = match value.kind() {
        Kind::Number | Kind::Int32 => names.number,
        Kind::Bool => names.boolean,
        Kind::Undefined | Kind::Empty => names.undefined,
        Kind::Null => names.object,
        Kind::String => names.string,
        Kind::Symbol => names.symbol,
        Kind::BigInt => names.bigint,
        Kind::Object => {
            if is_html_dda(cx.heap, value) {
                names.undefined
            } else if is_callable(cx.heap, value) {
                names.function
            } else {
                names.object
            }
        }
    };
    Value::string(name)
}

// ---- strings ----

pub(crate) fn units(heap: &Heap, string: StringId) -> Vec<u16> {
    heap.string(string).repr().units().collect()
}

/// [`units`] of a string a script sized: the copy is admitted against the
/// heap cap and counted as work.
pub(crate) fn try_units(cx: &mut Cx<'_>, string: StringId) -> Result<Vec<u16>, Throw> {
    let length = cx.heap.string_len(string);
    let mut out = Vec::new();
    super::error::reserve(cx, &mut out, length, &[Value::string(string)])?;
    cx.heap.vm.work(length);
    out.extend(cx.heap.string(string).repr().units());
    Ok(out)
}

pub(crate) fn string_text(heap: &Heap, value: Value) -> String {
    heap.string_text(value.as_string().expect("a string"))
}

fn string_eq(heap: &Heap, a: StringId, b: StringId) -> bool {
    a == b || heap.string(a).repr() == heap.string(b).repr()
}

fn string_cmp(heap: &Heap, a: StringId, b: StringId) -> Ordering {
    let (a, b) = (heap.string(a).repr(), heap.string(b).repr());
    match (a.view(), b.view()) {
        (UnitSlice::OneByte(a), UnitSlice::OneByte(b)) => a.cmp(b),
        (UnitSlice::TwoByte(a), UnitSlice::TwoByte(b)) => a.cmp(b),
        _ => a.units().cmp(b.units()),
    }
}

fn alloc_text(cx: &mut Cx<'_>, text: &str) -> Result<Value, Throw> {
    cx.heap
        .alloc_string(text)
        .map(Value::string)
        .map_err(|error| heap_error(cx, error))
}

pub(crate) fn alloc_units(cx: &mut Cx<'_>, units: &[u16]) -> Result<Value, Throw> {
    cx.heap
        .alloc_string_units(units)
        .map(Value::string)
        .map_err(|error| heap_error(cx, error))
}

/// The shortest concatenation made a rope.
const ROPE_MIN: usize = 64;

/// QuickJS's `JS_STRING_LEN_MAX`.
pub(crate) const MAX_STRING_LEN: usize = (1 << 30) - 1;

/// `a + b` for two strings.
///
/// A result of at least [`ROPE_MIN`] units is a rope; a shorter one is copied,
/// which keeps short keys flat.
pub(crate) fn concat(cx: &mut Cx<'_>, a: StringId, b: StringId) -> Result<Value, Throw> {
    let (left_len, right_len) = (cx.heap.string_len(a), cx.heap.string_len(b));
    if right_len == 0 {
        return Ok(Value::string(a));
    }
    if left_len == 0 {
        return Ok(Value::string(b));
    }
    if left_len + right_len >= ROPE_MIN {
        if left_len + right_len > MAX_STRING_LEN {
            return Err(error::string_too_long(cx));
        }
        return cx
            .heap
            .alloc_rope(a, b)
            .map(Value::string)
            .map_err(|error| heap_error(cx, error));
    }
    let (left, right) = (cx.heap.string(a).repr(), cx.heap.string(b).repr());
    // Two one-byte strings join as bytes; the result is canonical as is.
    if let (StringRepr::OneByte(left), StringRepr::OneByte(right)) = (left, right) {
        let mut joined = Joined::<ROPE_MIN>::new();
        joined.push(left);
        joined.push(right);
        return alloc_joined(cx, joined);
    }
    let mut joined = Vec::with_capacity(left.len() + right.len());
    joined.extend(left.units());
    joined.extend(right.units());
    alloc_units(cx, &joined)
}

#[inline]
fn alloc_joined(cx: &mut Cx<'_>, joined: Joined<ROPE_MIN>) -> Result<Value, Throw> {
    cx.heap
        .alloc_string_repr(joined.repr())
        .map(Value::string)
        .map_err(|error| heap_error(cx, error))
}

/// One operand of a [`concat_n`] join: a string, or a number's digits,
/// which need no string record of their own.
enum Piece {
    String(StringId),
    Digits(String),
}

/// `x0 + x1 + … + xn`, the operands of `ConcatN`: a chain of `+` from the
/// left, each step converting its right operand as [`add`] does. Once the
/// sum is a string every later step is a string concatenation, so the
/// strings are joined once instead of through an intermediate per `+`.
#[inline(never)]
pub(crate) fn concat_n(cx: &mut Cx<'_>, operands: &[Value]) -> Result<Value, Throw> {
    scoped(cx, |cx| {
        let (mut sum, mut rest) = (operands[0], &operands[1..]);
        while sum.as_string().is_none() {
            let Some((&next, tail)) = rest.split_first() else {
                return Ok(sum);
            };
            sum = add(cx, sum, next)?;
            root(cx, sum);
            rest = tail;
        }
        let first = sum.as_string().unwrap();
        let mut pieces = Vec::with_capacity(rest.len());
        let mut len = cx.heap.string_len(first);
        for &operand in rest {
            let primitive = to_primitive(cx, operand, Hint::Default)?;
            root(cx, primitive);
            let piece = match primitive.kind() {
                Kind::Int32 => Piece::Digits(primitive.as_int32().unwrap().to_string()),
                Kind::Number => Piece::Digits(number::to_string(primitive.as_f64().unwrap())),
                _ => {
                    let string = to_string(cx, primitive)?;
                    root(cx, string);
                    Piece::String(string.as_string().unwrap())
                }
            };
            len += match &piece {
                Piece::String(id) => cx.heap.string_len(*id),
                Piece::Digits(digits) => digits.len(),
            };
            if len > MAX_STRING_LEN {
                return Err(error::string_too_long(cx));
            }
            pieces.push(piece);
        }
        let first_len = cx.heap.string_len(first);
        if len < ROPE_MIN {
            return join(cx, Some(first), &pieces);
        }
        if len - first_len < ROPE_MIN {
            // A long sum ending in short pieces: the pieces join flat and
            // the result is one rope over the first operand.
            let tail = join(cx, None, &pieces)?;
            return concat(cx, first, tail.as_string().unwrap());
        }
        let mut sum = first;
        for piece in &pieces {
            let next = match piece {
                Piece::String(id) => *id,
                Piece::Digits(digits) => alloc_text(cx, digits)?.as_string().unwrap(),
            };
            root(cx, Value::string(next));
            sum = concat(cx, sum, next)?.as_string().unwrap();
            root(cx, Value::string(sum));
        }
        Ok(Value::string(sum))
    })
}

/// [`concat_n`] when every operand is a one-byte string and the result is
/// shorter than [`ROPE_MIN`]: the units are copied once, with no conversion
/// to run. `None` otherwise.
pub(crate) fn join_short_strings(
    heap: &mut Heap,
    registers: core::ops::Range<usize>,
) -> Option<Result<Value, crate::HeapError>> {
    let mut len = 0;
    for register in registers.clone() {
        let id = heap.vm.registers[register].as_string()?;
        if !heap.string_is_one_byte(id) {
            return None;
        }
        len += heap.string_len(id);
        if len >= ROPE_MIN {
            return None;
        }
    }
    let mut joined = Joined::<ROPE_MIN>::new();
    for register in registers {
        let id = heap.vm.registers[register].as_string()?;
        let Some(StringRepr::OneByte(part)) = heap.string(id).flat() else {
            return None;
        };
        joined.push(part);
    }
    Some(heap.alloc_string_repr(joined.repr()).map(Value::string))
}

/// The flat string of `first` and `pieces`, one allocation.
fn join(cx: &mut Cx<'_>, first: Option<StringId>, pieces: &[Piece]) -> Result<Value, Throw> {
    let heap = &*cx.heap;
    let strings = first
        .into_iter()
        .chain(pieces.iter().filter_map(|piece| match piece {
            Piece::String(id) => Some(*id),
            Piece::Digits(_) => None,
        }));
    let one_byte = strings.clone().all(|id| heap.string_is_one_byte(id));
    let (mut bytes, mut units): (Vec<u8>, Vec<u16>) = (Vec::new(), Vec::new());
    let first = first.map(Piece::String);
    for piece in first.iter().chain(pieces) {
        match piece {
            Piece::String(id) => match heap.string(*id).repr() {
                StringRepr::OneByte(part) if one_byte => bytes.extend_from_slice(part),
                repr => units.extend(repr.units()),
            },
            Piece::Digits(digits) if one_byte => bytes.extend_from_slice(digits.as_bytes()),
            Piece::Digits(digits) => units.extend(digits.bytes().map(u16::from)),
        }
    }
    if one_byte {
        cx.heap
            .alloc_string_repr(StringRepr::OneByte(bytes.into()))
            .map(Value::string)
            .map_err(|error| heap_error(cx, error))
    } else {
        alloc_units(cx, &units)
    }
}

// ---- conversions ----

/// `ToPrimitive`: `valueOf` then `toString` (or the reverse for a string
/// hint), the first that returns a primitive.
pub(crate) fn to_primitive(cx: &mut Cx<'_>, value: Value, hint: Hint) -> Result<Value, Throw> {
    let Some(object) = value.as_object() else {
        return Ok(value);
    };
    if !cx.heap.vm.enter_native() {
        return Err(error::stack_overflow(cx));
    }
    let result = scoped(cx, |cx| {
        root(cx, value);
        to_primitive_object(cx, object, hint)
    });
    cx.heap.vm.leave_native();
    result
}

fn to_primitive_object(cx: &mut Cx<'_>, object: ObjectId, hint: Hint) -> Result<Value, Throw> {
    let names = cx.realm.names;
    // `@@toPrimitive` first (Date and Symbol prototypes have one).
    let key = crate::runtime::WellKnown::key(cx.realm.symbols.to_primitive);
    let exotic = property::get_known(cx, Value::object(object), key)?;
    if !exotic.is_undefined() && !exotic.is_null() {
        if !is_callable(cx.heap, exotic) {
            return Err(error::not_callable(cx, exotic));
        }
        let hint = match hint {
            Hint::Default => names.default,
            Hint::Number => names.number,
            Hint::String => names.string,
        };
        let result = super::call(cx, exotic, Value::object(object), &[Value::string(hint)])?;
        if result.as_object().is_some() {
            return Err(error::type_error(cx, "toPrimitive"));
        }
        return Ok(result);
    }
    ordinary_to_primitive(cx, object, hint)
}

/// `OrdinaryToPrimitive(object, hint)`.
pub(crate) fn ordinary_to_primitive(
    cx: &mut Cx<'_>,
    object: ObjectId,
    hint: Hint,
) -> Result<Value, Throw> {
    let names = cx.realm.names;
    let order = if hint == Hint::String {
        [names.to_string, names.value_of]
    } else {
        [names.value_of, names.to_string]
    };
    for name in order {
        let method = property::get_known(cx, Value::object(object), Names::key(name))?;
        if is_callable(cx.heap, method) {
            let result = super::call(cx, method, Value::object(object), &[])?;
            if result.as_object().is_none() {
                return Ok(result);
            }
        }
    }
    Err(error::type_error(cx, "toPrimitive"))
}

/// `Error.prototype.toString`.
pub(crate) fn error_text(cx: &mut Cx<'_>, object: ObjectId) -> Result<Value, Throw> {
    let names = cx.realm.names;
    let part = |cx: &mut Cx<'_>, key: StringId, default: &str| -> Result<Vec<u16>, Throw> {
        let value = property::get_value(cx, object, Names::key(key))?;
        if value.is_undefined() {
            return Ok(default.encode_utf16().collect());
        }
        let text = to_string(cx, value)?;
        Ok(units(cx.heap, text.as_string().unwrap()))
    };
    let name = part(cx, names.name, "Error")?;
    let message = part(cx, names.message, "")?;
    let mut text = name;
    if !text.is_empty() && !message.is_empty() {
        text.extend(": ".encode_utf16());
    }
    text.extend(message);
    alloc_units(cx, &text)
}

/// `ToString`; the result is a string value.
pub(crate) fn to_string(cx: &mut Cx<'_>, value: Value) -> Result<Value, Throw> {
    let names = &cx.realm.names;
    match value.kind() {
        Kind::String => Ok(value),
        Kind::Int32 => alloc_text(cx, int32_digits(value.as_int32().unwrap(), &mut [0; 11])),
        Kind::Number => alloc_text(cx, &number::to_string(value.as_f64().unwrap())),
        Kind::Bool => Ok(Value::string(if value == Value::TRUE {
            names.true_
        } else {
            names.false_
        })),
        Kind::Undefined | Kind::Empty => Ok(Value::string(names.undefined)),
        Kind::Null => Ok(Value::string(names.null)),
        Kind::Symbol => Err(error::type_error(cx, "cannot convert symbol to string")),
        Kind::BigInt => {
            let value = big(cx.heap, value);
            if qjs::to_string_check(&value, 10).is_err() {
                return Err(error::range_error(cx, "BigInt is too large to allocate"));
            }
            cx.heap
                .vm
                .work(value.limbs.len().saturating_mul(value.limbs.len()));
            alloc_text(cx, &value.to_string_radix10())
        }
        Kind::Object => {
            let primitive = to_primitive(cx, value, Hint::String)?;
            to_string(cx, primitive)
        }
    }
}

/// The decimal digits of `value`, written at the end of `buffer`.
pub(crate) fn int32_digits(value: i32, buffer: &mut [u8; 11]) -> &str {
    let mut left = value.unsigned_abs();
    let mut at = buffer.len();
    loop {
        at -= 1;
        buffer[at] = b'0' + (left % 10) as u8;
        left /= 10;
        if left == 0 {
            break;
        }
    }
    if value < 0 {
        at -= 1;
        buffer[at] = b'-';
    }
    core::str::from_utf8(&buffer[at..]).expect("ASCII digits")
}

/// `ToString` as Rust text.
pub(crate) fn display(cx: &mut Cx<'_>, value: Value) -> Result<String, Throw> {
    let text = to_string(cx, value)?;
    Ok(string_text(cx.heap, text))
}

/// `ToNumber`.
pub(crate) fn to_number(cx: &mut Cx<'_>, value: Value) -> Result<f64, Throw> {
    match value.kind() {
        Kind::Int32 | Kind::Number => Ok(value.as_f64().unwrap()),
        Kind::Undefined | Kind::Empty => Ok(f64::NAN),
        Kind::Null => Ok(0.0),
        Kind::Bool => Ok(if value == Value::TRUE { 1.0 } else { 0.0 }),
        Kind::String => {
            let repr = &cx.heap.string(value.as_string().unwrap()).repr();
            if let UnitSlice::OneByte(bytes) = repr.view()
                && let Some(number) = number::parse_digits(bytes)
            {
                return Ok(number);
            }
            Ok(number::parse(&repr.units().collect::<Vec<_>>()))
        }
        Kind::Symbol => Err(error::type_error(cx, "cannot convert symbol to number")),
        Kind::BigInt => Err(error::type_error(cx, "cannot convert bigint to number")),
        Kind::Object => {
            let primitive = to_primitive(cx, value, Hint::Number)?;
            to_number(cx, primitive)
        }
    }
}

/// `ToNumeric`: a number value or a BigInt.
pub(crate) fn to_numeric(cx: &mut Cx<'_>, value: Value) -> Result<Value, Throw> {
    if value.is_number() {
        return Ok(value);
    }
    let primitive = to_primitive(cx, value, Hint::Number)?;
    if primitive.as_bigint().is_some() {
        return Ok(primitive);
    }
    Ok(number::number(to_number(cx, primitive)?))
}

/// `ToPropertyKey`.
#[inline(never)]
pub(crate) fn to_property_key(cx: &mut Cx<'_>, value: Value) -> Result<PropertyKey, Throw> {
    match value.kind() {
        Kind::Int32 => {
            let int = value.as_int32().unwrap();
            if let Some(key) = u32::try_from(int).ok().and_then(PropertyKey::index) {
                return Ok(key);
            }
            key_from_text(cx, &int.to_string())
        }
        Kind::String => {
            let id = value.as_string().unwrap();
            let record = cx.heap.string(id);
            if record.is_atom {
                return Ok(if record.array_index == NONE {
                    PropertyKey::atom(id)
                } else {
                    PropertyKey::index(record.array_index).unwrap_or(PropertyKey::atom(id))
                });
            }
            cx.heap
                .property_key_string(id)
                .map_err(|error| heap_error(cx, error))
        }
        Kind::Symbol => Ok(PropertyKey::symbol(value.as_symbol().unwrap())),
        Kind::Object => {
            let primitive = to_primitive(cx, value, Hint::String)?;
            to_property_key(cx, primitive)
        }
        _ => {
            let text = to_string(cx, value)?;
            to_property_key(cx, text)
        }
    }
}

fn key_from_text(cx: &mut Cx<'_>, text: &str) -> Result<PropertyKey, Throw> {
    cx.heap
        .property_key(text)
        .map_err(|error| heap_error(cx, error))
}

// ---- BigInt ----

pub(crate) fn big(heap: &Heap, value: Value) -> Big {
    let record = heap.bigint(value.as_bigint().expect("a BigInt"));
    Big::new(record.negative, record.limbs.to_vec())
}

fn big_value(cx: &mut Cx<'_>, value: Result<Big, BigError>) -> Result<Value, Throw> {
    match value {
        Ok(value) => cx
            .heap
            .alloc_bigint(value.negative, &value.limbs)
            .map(Value::bigint)
            .map_err(|error| heap_error(cx, error)),
        Err(BigError::DivisionByZero) => Err(error::range_error(cx, "BigInt division by zero")),
        Err(BigError::NegativeExponent) => Err(error::range_error(cx, "BigInt negative exponent")),
        Err(BigError::TooLarge) => Err(error::range_error(cx, "BigInt is too large to allocate")),
        Err(BigError::PowTooLarge) => Err(error::range_error(cx, "BigInt is too large")),
    }
}

/// A BigInt and a number in one operator: QuickJS converts the BigInt to a
/// number and fails (`>>>` refuses any BigInt operand first).
#[cold]
#[inline(never)]
fn mixed(cx: &mut Cx<'_>, op: Arith) -> Throw {
    if op == Arith::Shr {
        return shr_bigint(cx);
    }
    error::worded(cx, "cannot convert bigint to number", |_| {
        "Cannot mix BigInt and other types, use explicit conversions".into()
    })
}

#[cold]
#[inline(never)]
fn shr_bigint(cx: &mut Cx<'_>) -> Throw {
    error::type_error(cx, "bigint operands are forbidden for >>>")
}

// ---- arithmetic ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Shl,
    Sar,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
}

/// `x + y` past the number fast paths: string concatenation or numeric
/// addition after `ToPrimitive`.
#[inline(never)]
pub(crate) fn add(cx: &mut Cx<'_>, x: Value, y: Value) -> Result<Value, Throw> {
    if let (Some(a), Some(b)) = (x.as_string(), y.as_string()) {
        return concat(cx, a, b);
    }
    // The digits of a number need no string of their own.
    let digits = &mut [0; 11];
    if let (Some(string), Some(number)) = (x.as_string(), y.as_int32())
        && cx.heap.string_len(string) < ROPE_MIN - digits.len()
        && let StringRepr::OneByte(text) = cx.heap.string(string).repr()
    {
        let mut joined = Joined::<ROPE_MIN>::new();
        joined.push(text);
        joined.push(int32_digits(number, digits).as_bytes());
        return alloc_joined(cx, joined);
    }
    if let (Some(number), Some(string)) = (x.as_int32(), y.as_string())
        && cx.heap.string_len(string) < ROPE_MIN - digits.len()
        && let StringRepr::OneByte(text) = cx.heap.string(string).repr()
    {
        let mut joined = Joined::<ROPE_MIN>::new();
        joined.push(int32_digits(number, digits).as_bytes());
        joined.push(text);
        return alloc_joined(cx, joined);
    }
    // Two BigInts convert to nothing, and are read before the result is made.
    if x.as_bigint().is_some() && y.as_bigint().is_some() {
        return numeric(cx, Arith::Add, x, y);
    }
    scoped(cx, |cx| {
        let px = to_primitive(cx, x, Hint::Default)?;
        root(cx, px);
        let py = to_primitive(cx, y, Hint::Default)?;
        root(cx, py);
        if px.as_string().is_some() || py.as_string().is_some() {
            let sx = to_string(cx, px)?;
            root(cx, sx);
            let sy = to_string(cx, py)?;
            return concat(cx, sx.as_string().unwrap(), sy.as_string().unwrap());
        }
        numeric(cx, Arith::Add, px, py)
    })
}

/// A binary numeric operator on any operands.
#[inline(never)]
pub(crate) fn arith(cx: &mut Cx<'_>, op: Arith, x: Value, y: Value) -> Result<Value, Throw> {
    if op == Arith::Add {
        return add(cx, x, y);
    }
    // Numbers need no conversion, so nothing here needs a root.
    if let (Some(a), Some(b)) = (x.as_f64(), y.as_f64()) {
        return Ok(number_op(op, a, b));
    }
    if x.as_bigint().is_some() && y.as_bigint().is_some() {
        return numeric(cx, op, x, y);
    }
    scoped(cx, |cx| {
        let a = to_numeric(cx, x)?;
        root(cx, a);
        let b = to_numeric(cx, y)?;
        root(cx, b);
        numeric(cx, op, a, b)
    })
}

/// `op` on two primitives (converted with `ToNumeric` here).
fn numeric(cx: &mut Cx<'_>, op: Arith, x: Value, y: Value) -> Result<Value, Throw> {
    let a = to_numeric(cx, x)?;
    let b = to_numeric(cx, y)?;
    match (a.as_bigint().is_some(), b.as_bigint().is_some()) {
        (false, false) => Ok(number_op(op, a.as_f64().unwrap(), b.as_f64().unwrap())),
        (true, true) => {
            if matches!(op, Arith::Add | Arith::Sub | Arith::Mul)
                && let Some(result) = short_big(cx, op, a, b)
            {
                return result;
            }
            let (a, b) = (big(cx.heap, a), big(cx.heap, b));
            // Products and quotients take the product of the lengths.
            cx.heap.vm.work(match op {
                Arith::Mul | Arith::Div | Arith::Mod => a.limbs.len() * b.limbs.len(),
                _ => a.limbs.len() + b.limbs.len(),
            });
            let result = match op {
                Arith::Add => qjs::add(&a, &b, false),
                Arith::Sub => qjs::add(&a, &b, true),
                Arith::Mul => qjs::mul(&a, &b),
                Arith::Div => qjs::div_rem(&a, &b, false),
                Arith::Mod => qjs::div_rem(&a, &b, true),
                Arith::Pow => qjs::pow(&a, &b),
                Arith::Shl => qjs::shift(&a, &b, false),
                Arith::Sar => qjs::shift(&a, &b, true),
                Arith::Shr => return Err(shr_bigint(cx)),
                Arith::BitAnd => qjs::logic(&a, &b, Big::bit_and),
                Arith::BitOr => qjs::logic(&a, &b, Big::bit_or),
                Arith::BitXor => qjs::logic(&a, &b, Big::bit_xor),
            };
            if let (Arith::Pow | Arith::Shl, Ok(value)) = (op, &result) {
                cx.heap.vm.work(value.limbs.len() * value.limbs.len());
            }
            big_value(cx, result)
        }
        _ => Err(mixed(cx, op)),
    }
}

/// `+`, `-` and `*` of short BigInts, from the operands where they are: one
/// allocation, the result's. `None` for longer ones.
#[inline]
fn short_big(cx: &mut Cx<'_>, op: Arith, a: Value, b: Value) -> Option<Result<Value, Throw>> {
    let x = cx.heap.bigint(a.as_bigint()?);
    let y = cx.heap.bigint(b.as_bigint()?);
    let (m, n) = (x.limbs.len(), y.limbs.len());
    if m > crate::vm::bigint::SHORT || n > crate::vm::bigint::SHORT {
        return None;
    }
    let left = (x.negative, &*x.limbs);
    let (negative, limbs) = match op {
        Arith::Mul => crate::vm::bigint::short_product(left, (y.negative, &y.limbs)),
        Arith::Sub => crate::vm::bigint::short_sum(left, (!y.negative, &y.limbs)),
        _ => crate::vm::bigint::short_sum(left, (y.negative, &y.limbs)),
    };
    cx.heap
        .vm
        .work(if op == Arith::Mul { m * n } else { m + n });
    let result = cx
        .heap
        .alloc_bigint_boxed(negative, limbs.into_boxed_slice());
    Some(
        result
            .map(Value::bigint)
            .map_err(|error| heap_error(cx, error)),
    )
}

/// `a % b`. Whole numbers below 2^53 need one
/// division. Their quotient is at least 1/b below the next whole number, which is more than it
/// is rounded by, so that its whole part is exact, and so are the product and the difference.
fn remainder(a: f64, b: f64) -> f64 {
    const LIMIT: f64 = (1_u64 << 53) as f64;
    let whole = |x: f64| x as i64 as f64;
    let (x, y) = (a.abs(), b.abs());
    if x < LIMIT && (1.0..LIMIT).contains(&y) && whole(x) == x && whole(y) == y {
        return (x - whole(x / y) * y).copysign(a);
    }
    if x < y {
        return a;
    }
    if x < f64::INFINITY && y > 0.0 {
        return long_remainder(x, y).copysign(a);
    }
    f64::NAN
}

/// `x % y` of finite numbers, `x >= y > 0`. `fmod` finds the quotient a bit at a time; this
/// takes as many bits per division as the divisor's leading zeros leave room for.
#[inline(never)]
fn long_remainder(x: f64, y: f64) -> f64 {
    // The number is `mantissa * 2^exponent`, with 53 bits of mantissa.
    let parts = |v: f64| {
        let (bits, scale) = if v < f64::MIN_POSITIVE {
            ((v * (1_u64 << 53) as f64).to_bits(), 53)
        } else {
            (v.to_bits(), 0)
        };
        let mantissa = bits & ((1 << 52) - 1) | 1 << 52;
        (mantissa, (bits >> 52) as i32 - 1075 - scale)
    };
    let ((mut rest, high), (divisor, low)) = (parts(x), parts(y));
    let mut left = (high - low) as u32;
    let even = divisor.trailing_zeros().min(left);
    let divisor = divisor >> even;
    left -= even;
    rest %= divisor;
    while left > 0 && rest != 0 {
        let step = left.min(divisor.leading_zeros());
        rest = (rest << step) % divisor;
        left -= step;
    }
    // The remainder is a multiple of `2^low`, so both products are exact.
    let exponent = low + even as i32;
    if exponent >= -1022 {
        rest as f64 * f64::from_bits(((exponent + 1023) as u64) << 52)
    } else {
        rest as f64 * f64::MIN_POSITIVE * f64::from_bits(((exponent + 2045) as u64) << 52)
    }
}

pub(crate) fn number_op(op: Arith, a: f64, b: f64) -> Value {
    let int = |value: i32| Value::int32(value);
    match op {
        Arith::Add => number::number(a + b),
        Arith::Sub => number::number(a - b),
        Arith::Mul => number::number(a * b),
        Arith::Div => number::number(a / b),
        Arith::Mod => number::number(remainder(a, b)),
        Arith::Pow => number::number(number::pow(a, b)),
        Arith::Shl => int(number::to_int32(a).wrapping_shl(number::to_uint32(b) & 31)),
        Arith::Sar => int(number::to_int32(a) >> (number::to_uint32(b) & 31)),
        Arith::Shr => {
            let shifted = number::to_uint32(a) >> (number::to_uint32(b) & 31);
            number::number(f64::from(shifted))
        }
        Arith::BitAnd => int(number::to_int32(a) & number::to_int32(b)),
        Arith::BitOr => int(number::to_int32(a) | number::to_int32(b)),
        Arith::BitXor => int(number::to_int32(a) ^ number::to_int32(b)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unary {
    Neg,
    Plus,
    ToNumeric,
    Inc,
    Dec,
    BitNot,
}

#[inline(never)]
pub(crate) fn unary(cx: &mut Cx<'_>, op: Unary, x: Value) -> Result<Value, Throw> {
    if op == Unary::Plus {
        let value = to_numeric(cx, x)?;
        let Some(number) = value.as_f64() else {
            return Err(error::type_error(cx, "bigint argument with unary +"));
        };
        return Ok(number::number(number));
    }
    let value = to_numeric(cx, x)?;
    if value.as_bigint().is_some() {
        let value = big(cx.heap, value);
        let one = Big::from_i64(1);
        let result = match op {
            Unary::Neg => qjs::neg(&value),
            Unary::ToNumeric => Ok(value),
            Unary::Inc => qjs::add(&value, &one, false),
            // BigInt::subtract (13.4.5.1): x - 1 for every BigInt.
            Unary::Dec => qjs::add(&value, &one, true),
            Unary::BitNot => qjs::not(&value),
            Unary::Plus => unreachable!(),
        };
        return big_value(cx, result);
    }
    let number = value.as_f64().unwrap();
    Ok(match op {
        Unary::Neg => number::number(-number),
        Unary::ToNumeric => value,
        Unary::Inc => number::number(number + 1.0),
        Unary::Dec => number::number(number - 1.0),
        Unary::BitNot => Value::int32(!number::to_int32(number)),
        Unary::Plus => unreachable!(),
    })
}

// ---- comparison ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Relation {
    Lt,
    Lte,
    Gt,
    Gte,
}

/// The value of `x op y`: `false` when the comparison is undefined (NaN).
#[inline(never)]
pub(crate) fn relation(cx: &mut Cx<'_>, op: Relation, x: Value, y: Value) -> Result<bool, Throw> {
    Ok(match op {
        Relation::Lt => less(cx, x, y, true)? == Some(true),
        Relation::Gt => less(cx, y, x, false)? == Some(true),
        Relation::Lte => less(cx, y, x, false)? == Some(false),
        Relation::Gte => less(cx, x, y, true)? == Some(false),
    })
}

/// `IsLessThan(x, y, LeftFirst)`: `None` for undefined.
fn less(cx: &mut Cx<'_>, x: Value, y: Value, left_first: bool) -> Result<Option<bool>, Throw> {
    scoped(cx, |cx| {
        let (px, py) = if left_first {
            let px = to_primitive(cx, x, Hint::Number)?;
            root(cx, px);
            (px, to_primitive(cx, y, Hint::Number)?)
        } else {
            let py = to_primitive(cx, y, Hint::Number)?;
            root(cx, py);
            (to_primitive(cx, x, Hint::Number)?, py)
        };
        root(cx, px);
        root(cx, py);
        if let (Some(a), Some(b)) = (px.as_string(), py.as_string()) {
            return Ok(Some(string_cmp(cx.heap, a, b) == Ordering::Less));
        }
        let parse_big = |cx: &Cx<'_>, value: Value| Big::parse(&string_text(cx.heap, value));
        if px.as_bigint().is_some() && py.as_string().is_some() {
            return Ok(parse_big(cx, py).map(|b| big(cx.heap, px).cmp(&b) == Ordering::Less));
        }
        if px.as_string().is_some() && py.as_bigint().is_some() {
            return Ok(parse_big(cx, px).map(|a| a.cmp(&big(cx.heap, py)) == Ordering::Less));
        }
        let a = to_numeric(cx, px)?;
        let b = to_numeric(cx, py)?;
        Ok(match (a.as_bigint().is_some(), b.as_bigint().is_some()) {
            (false, false) => {
                let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                if a.is_nan() || b.is_nan() {
                    None
                } else {
                    Some(a < b)
                }
            }
            (true, true) => Some(big(cx.heap, a).cmp(&big(cx.heap, b)) == Ordering::Less),
            (true, false) => compare_big_number(&big(cx.heap, a), b.as_f64().unwrap())
                .map(|order| order == Ordering::Less),
            (false, true) => compare_big_number(&big(cx.heap, b), a.as_f64().unwrap())
                .map(|order| order == Ordering::Greater),
        })
    })
}

/// The order of a BigInt against a number, `None` for NaN.
fn compare_big_number(a: &Big, b: f64) -> Option<Ordering> {
    if b.is_nan() {
        return None;
    }
    if b.is_infinite() {
        return Some(if b > 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        });
    }
    let floor = crate::float::floor(b);
    let order = a.cmp(&Big::from_f64(floor).expect("finite integral"));
    Some(if order == Ordering::Equal && floor != b {
        Ordering::Less
    } else {
        order
    })
}

/// `IsStrictlyEqual`.
pub(crate) fn strict_eq(heap: &Heap, x: Value, y: Value) -> bool {
    if x.is_number() && y.is_number() {
        return x.as_f64() == y.as_f64();
    }
    if let (Some(a), Some(b)) = (x.as_string(), y.as_string()) {
        return string_eq(heap, a, b);
    }
    if let (Some(a), Some(b)) = (x.as_bigint(), y.as_bigint()) {
        return heap.bigint(a) == heap.bigint(b);
    }
    x == y
}

/// `SameValueZero` over the heap.
pub(crate) fn same_value_zero_heap(heap: &Heap, x: Value, y: Value) -> bool {
    if let (Some(a), Some(b)) = (x.as_f64(), y.as_f64()) {
        return a == b || (a.is_nan() && b.is_nan());
    }
    strict_eq(heap, x, y)
}

/// `IsLooselyEqual`.
#[inline(never)]
pub(crate) fn loose_eq(cx: &mut Cx<'_>, x: Value, y: Value) -> Result<bool, Throw> {
    let (kx, ky) = (class(x), class(y));
    if kx == ky {
        return Ok(kx == Class::Nullish || strict_eq(cx.heap, x, y));
    }
    use Class as C;
    Ok(match (kx, ky) {
        (C::Nullish, C::Object) => is_html_dda(cx.heap, y),
        (C::Object, C::Nullish) => is_html_dda(cx.heap, x),
        (C::Nullish, _) | (_, C::Nullish) => false,
        (C::Number, C::String) => {
            let b = to_number(cx, y)?;
            x.as_f64() == Some(b)
        }
        (C::String, C::Number) => {
            let a = to_number(cx, x)?;
            Some(a) == y.as_f64()
        }
        (C::BigInt, C::String) => match Big::parse(&string_text(cx.heap, y)) {
            Some(b) => big(cx.heap, x) == b,
            None => false,
        },
        (C::String, C::BigInt) => return loose_eq(cx, y, x),
        (C::Bool, _) => {
            let a = number::number(to_number(cx, x)?);
            return loose_eq(cx, a, y);
        }
        (_, C::Bool) => {
            let b = number::number(to_number(cx, y)?);
            return loose_eq(cx, x, b);
        }
        (C::Object, C::Number | C::String | C::BigInt | C::Symbol) => {
            let primitive = to_primitive(cx, x, Hint::Default)?;
            return scoped(cx, |cx| {
                root(cx, primitive);
                loose_eq(cx, primitive, y)
            });
        }
        (C::Number | C::String | C::BigInt | C::Symbol, C::Object) => {
            let primitive = to_primitive(cx, y, Hint::Default)?;
            return scoped(cx, |cx| {
                root(cx, primitive);
                loose_eq(cx, x, primitive)
            });
        }
        (C::BigInt, C::Number) => {
            compare_big_number(&big(cx.heap, x), y.as_f64().unwrap()) == Some(Ordering::Equal)
        }
        (C::Number, C::BigInt) => {
            compare_big_number(&big(cx.heap, y), x.as_f64().unwrap()) == Some(Ordering::Equal)
        }
        _ => false,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Nullish,
    Number,
    String,
    Bool,
    Symbol,
    BigInt,
    Object,
}

fn class(value: Value) -> Class {
    match value.kind() {
        Kind::Undefined | Kind::Null | Kind::Empty => Class::Nullish,
        Kind::Number | Kind::Int32 => Class::Number,
        Kind::String => Class::String,
        Kind::Bool => Class::Bool,
        Kind::Symbol => Class::Symbol,
        Kind::BigInt => Class::BigInt,
        Kind::Object => Class::Object,
    }
}

/// `x instanceof f`: `f[Symbol.hasInstance]` when it is not the intrinsic
/// one, else `OrdinaryHasInstance`.
#[inline(never)]
pub(crate) fn instance_of(cx: &mut Cx<'_>, x: Value, f: Value) -> Result<bool, Throw> {
    let Some(function) = f.as_object() else {
        return Err(error::worded(
            cx,
            "invalid 'instanceof' right operand",
            |_| "Right-hand side of 'instanceof' is not an object".into(),
        ));
    };
    // A constructor closure with its cached shape: `prototype` is its third
    // slot and `@@hasInstance` the intrinsic one (below).
    let shape = cx.heap.shape_of(function);
    if cx.heap.closure_shapes.contains(&Some(shape))
        && cx.heap.shape(shape).width == 3
        && cx.heap.prototype_of_shape(shape)
            == Some(
                cx.realm
                    .intrinsic(crate::runtime::Intrinsic::FunctionPrototype),
            )
        && let Some(prototype) = cx.heap.get_slot(function, 2).as_object()
    {
        let Some(object) = x.as_object() else {
            return Ok(false);
        };
        return inherits(cx, f, object, prototype);
    }
    let key = crate::runtime::WellKnown::key(cx.realm.symbols.has_instance);
    // A closure with only its own `length`, `name` and `prototype` inherits
    // `@@hasInstance` from `%Function.prototype%` (non-writable and
    // non-configurable there): no lookup needed.
    let function_prototype = cx
        .realm
        .intrinsic(crate::runtime::Intrinsic::FunctionPrototype);
    let shape = Some(cx.heap.shape_of(function));
    let plain_closure = cx.heap.object_kind(function) == crate::ObjectKind::Function
        && cx.heap.prototype_of(function) == Some(function_prototype)
        && (cx.heap.closure_shapes.contains(&shape)
            || cx.heap.pending_closure_shapes.contains(&shape));
    let handler = if plain_closure {
        Value::UNDEFINED
    } else {
        property::get_known(cx, f, key)?
    };
    let intrinsic = plain_closure
        || handler.as_object().is_some_and(|handler| {
            cx.heap.object_kind(handler) == crate::ObjectKind::Function
                && cx.heap.function_record(handler).native
                    == crate::builtins::Native::FunctionHasInstance.index()
        });
    if !intrinsic && !handler.is_undefined() && !handler.is_null() {
        if !is_callable(cx.heap, handler) {
            return Err(error::not_callable(cx, handler));
        }
        let result = super::call(cx, handler, f, &[x])?;
        return Ok(to_boolean(cx.heap, result));
    }
    if !intrinsic {
        // QuickJS's legacy case: no `@@hasInstance` at all.
        if !is_callable(cx.heap, f) {
            return Err(error::worded(
                cx,
                "invalid 'instanceof' right operand",
                |_| "Right-hand side of 'instanceof' is not callable".into(),
            ));
        }
        return ordinary_instance_of(cx, x, f, function);
    }
    // The intrinsic `@@hasInstance` runs as a native in QuickJS: a throw
    // inside lists it in the backtrace.
    let handler = match handler.as_object() {
        Some(_) => handler,
        None => {
            let key = crate::runtime::WellKnown::key(cx.realm.symbols.has_instance);
            cx.heap
                .lookup_own(function_prototype, key)
                .map_or(Value::UNDEFINED, |(slot, _)| {
                    cx.heap.get_slot(function_prototype, slot)
                })
        }
    };
    cx.heap.vm.natives.push(super::NativeSite {
        depth: cx.heap.vm.frames.len() as u32,
        pc: super::site_of(cx.site_pc),
        callee: handler,
    });
    let result = if is_callable(cx.heap, f) {
        ordinary_instance_of(cx, x, f, function)
    } else {
        Ok(false)
    };
    cx.heap.vm.natives.pop();
    result
}

/// `OrdinaryHasInstance(f, x)` for a callable `f` (the object `function`).
fn ordinary_instance_of(
    cx: &mut Cx<'_>,
    x: Value,
    f: Value,
    function: ObjectId,
) -> Result<bool, Throw> {
    let Some(object) = x.as_object() else {
        return Ok(false);
    };
    if cx.heap.object_kind(function) != crate::ObjectKind::Function {
        return super::object::ordinary_has_instance(cx, f, x);
    }
    let names = cx.realm.names;
    let prototype = property::get_known(cx, Value::object(function), Names::key(names.prototype))?;
    let Some(prototype) = prototype.as_object() else {
        return Err(error::bad_instance_prototype(cx, prototype));
    };
    inherits(cx, f, object, prototype)
}

/// Whether `prototype` is on the chain of `object` (a proxy on the way
/// hands the rest to `OrdinaryHasInstance`).
#[inline]
fn inherits(
    cx: &mut Cx<'_>,
    f: Value,
    mut object: ObjectId,
    prototype: ObjectId,
) -> Result<bool, Throw> {
    loop {
        if cx.heap.object_kind(object) == crate::ObjectKind::Proxy {
            return super::object::ordinary_has_instance(cx, f, Value::object(object));
        }
        let Some(next) = cx.heap.prototype_of(object) else {
            return Ok(false);
        };
        if next == prototype {
            return Ok(true);
        }
        object = next;
    }
}

/// `key in object`.
#[inline(never)]
pub(crate) fn has_property(cx: &mut Cx<'_>, key: Value, object: Value) -> Result<bool, Throw> {
    let Some(target) = object.as_object() else {
        return Err(error::bad_in(cx, key, object));
    };
    let key = to_property_key(cx, key)?;
    property::has(cx, target, key)
}

#[cfg(test)]
mod tests {
    use super::remainder;

    #[test]
    fn numbers_have_the_remainder_of_fmod() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let special = [
            0.0,
            0.5,
            1.0,
            3.0,
            1e-310,
            5e-324,
            1.5e-323,
            9_007_199_254_740_991.0,
            9_007_199_254_740_992.0,
            18_446_744_073_709_549_568.0,
            18_446_744_073_709_551_616.0,
            1e300,
            f64::MIN_POSITIVE,
            f64::INFINITY,
            f64::NAN,
        ];
        let mut number = |i: usize| {
            let size = next() % 66;
            // Near a multiple of the divisor now and then.
            let near = (next() % 1000 * (next() % 1_000_000_007)) as f64;
            let whole = (next() >> size.min(63)) as f64;
            let sign = if next() & 1 == 0 { 1.0 } else { -1.0 };
            sign * match i % 7 {
                0 => special[next() as usize % special.len()],
                1 => whole / 8.0,
                2 => f64::from_bits(next()).abs(),
                3 => near - (next() % 3) as f64,
                _ => whole,
            }
        };
        for i in 0..200_000 {
            let (mut a, b) = (number(i), number(i / 7));
            if i % 3 == 0 && (a * b).abs() < 1e16 {
                a = a.trunc() * b + (i % 5) as f64 - 2.0;
            }
            let (got, want) = (remainder(a, b), a % b);
            assert!(
                got.to_bits() == want.to_bits() || (got.is_nan() && want.is_nan()),
                "{a} % {b} = {got}, not {want}"
            );
        }
    }
}
