//! JavaScript values as Rust owns them.

use std::fmt;

use boa_gc::{Finalize, Trace, Tracer};
use oxide_core::{Rooted, Value};

use crate::builtins_js::{JsFunction, JsPromise};
use crate::property::PropertyKey;
use crate::{Context, JsNativeError, JsObject, JsResult, JsString, js_string};

/// The value a [`JsValue`] holds.
#[derive(Clone, Debug, Default)]
pub enum JsVariant {
    Null,
    #[default]
    Undefined,
    Boolean(bool),
    String(JsString),
    Float64(f64),
    Integer32(i32),
    BigInt(JsBigInt),
    Object(JsObject),
    Symbol(JsSymbol),
}

/// A JavaScript value. One of a heap object or symbol keeps it alive, except
/// inside data the collector traces.
#[derive(Clone, Default)]
pub struct JsValue(pub(crate) JsVariant);

/// A BigInt, by its decimal digits.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct JsBigInt(pub(crate) std::rc::Rc<str>);

/// A symbol.
#[derive(Clone)]
pub struct JsSymbol(pub(crate) SymbolRepr);

#[derive(Clone)]
pub(crate) enum SymbolRepr {
    /// A well-known symbol, by its name after `Symbol.`.
    WellKnown(&'static str),
    Heap(Rooted, Option<JsString>),
}

impl JsBigInt {
    pub fn to_string_radix(&self, radix: u32) -> String {
        if radix == 10 {
            return self.0.to_string();
        }
        let value: num_bigint::BigInt = self.0.parse().expect("decimal digits");
        value.to_str_radix(radix)
    }

    /// The integer whose digits in base `radix` are `text`.
    pub fn from_string_radix(text: &str, radix: u32) -> Option<Self> {
        let value = num_bigint::BigInt::parse_bytes(text.as_bytes(), radix)?;
        Some(JsBigInt(value.to_string().into()))
    }

    /// The nearest number.
    pub fn to_f64(&self) -> f64 {
        self.0.parse().unwrap_or(f64::NAN)
    }
}

macro_rules! bigint_from {
    ($($type:ty)*) => {$(
        impl From<$type> for JsBigInt {
            fn from(value: $type) -> Self {
                JsBigInt(value.to_string().into())
            }
        }
    )*};
}

bigint_from!(i32 u32 i64 u64 i128 u128 usize);

impl fmt::Display for JsBigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for JsBigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}n", self.0)
    }
}

macro_rules! well_known {
    ($($method:ident $name:literal,)*) => {
        impl JsSymbol {
            $(pub const fn $method() -> Self {
                JsSymbol(SymbolRepr::WellKnown($name))
            })*
        }
    };
}

well_known! {
    async_iterator "asyncIterator",
    has_instance "hasInstance",
    is_concat_spreadable "isConcatSpreadable",
    iterator "iterator",
    r#match "match",
    match_all "matchAll",
    replace "replace",
    search "search",
    species "species",
    split "split",
    to_primitive "toPrimitive",
    to_string_tag "toStringTag",
    unscopables "unscopables",
}

impl JsSymbol {
    pub fn description(&self) -> Option<JsString> {
        match &self.0 {
            SymbolRepr::WellKnown(name) => Some(js_string!("Symbol.", *name)),
            SymbolRepr::Heap(_, description) => description.clone(),
        }
    }
}

impl PartialEq for JsSymbol {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (SymbolRepr::WellKnown(a), SymbolRepr::WellKnown(b)) => a == b,
            (SymbolRepr::Heap(a, _), SymbolRepr::Heap(b, _)) => {
                a.value() == b.value() && a.same_heap(b)
            }
            // A lifted well-known symbol is `WellKnown`.
            _ => false,
        }
    }
}

impl Eq for JsSymbol {}

impl std::hash::Hash for JsSymbol {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match &self.0 {
            SymbolRepr::WellKnown(name) => name.hash(state),
            SymbolRepr::Heap(root, _) => root.value().bits().hash(state),
        }
    }
}

impl fmt::Debug for JsSymbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let description = self.description().unwrap_or_default();
        write!(f, "Symbol({})", description.to_std_string_escaped())
    }
}

impl JsValue {
    pub fn new<T: Into<JsValue>>(value: T) -> Self {
        value.into()
    }

    pub fn variant(&self) -> JsVariant {
        self.0.clone()
    }

    pub const fn undefined() -> Self {
        JsValue(JsVariant::Undefined)
    }

    pub const fn null() -> Self {
        JsValue(JsVariant::Null)
    }

    pub const fn nan() -> Self {
        JsValue(JsVariant::Float64(f64::NAN))
    }

    pub fn rational(value: f64) -> Self {
        JsValue(JsVariant::Float64(value))
    }

    pub fn is_object(&self) -> bool {
        matches!(self.0, JsVariant::Object(_))
    }

    pub fn as_object(&self) -> Option<JsObject> {
        self.object().cloned()
    }

    /// [`JsValue::as_object`] without a clone.
    pub fn object(&self) -> Option<&JsObject> {
        match &self.0 {
            JsVariant::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn into_object(self) -> Option<JsObject> {
        match self.0 {
            JsVariant::Object(object) => Some(object),
            _ => None,
        }
    }

    pub fn is_callable(&self) -> bool {
        self.object().is_some_and(JsObject::is_callable)
    }

    pub fn as_callable(&self) -> Option<JsObject> {
        self.object().filter(|object| object.is_callable()).cloned()
    }

    pub fn as_function(&self) -> Option<JsFunction> {
        self.as_callable().and_then(JsFunction::from_object)
    }

    pub fn is_constructor(&self) -> bool {
        self.object().is_some_and(JsObject::is_constructor)
    }

    pub fn as_constructor(&self) -> Option<JsObject> {
        self.object()
            .filter(|object| object.is_constructor())
            .cloned()
    }

    pub fn is_promise(&self) -> bool {
        self.as_promise().is_some()
    }

    pub fn as_promise(&self) -> Option<JsPromise> {
        self.as_object()
            .and_then(|object| JsPromise::from_object(object).ok())
    }

    pub fn is_symbol(&self) -> bool {
        matches!(self.0, JsVariant::Symbol(_))
    }

    pub fn as_symbol(&self) -> Option<JsSymbol> {
        match &self.0 {
            JsVariant::Symbol(symbol) => Some(symbol.clone()),
            _ => None,
        }
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self.0, JsVariant::Undefined)
    }

    pub fn is_null(&self) -> bool {
        matches!(self.0, JsVariant::Null)
    }

    pub fn is_null_or_undefined(&self) -> bool {
        self.is_null() || self.is_undefined()
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self.0 {
            JsVariant::Integer32(value) => Some(value),
            JsVariant::Float64(value) if f64::from(value as i32) == value => Some(value as i32),
            _ => None,
        }
    }

    pub fn is_number(&self) -> bool {
        matches!(self.0, JsVariant::Integer32(_) | JsVariant::Float64(_))
    }

    pub fn as_number(&self) -> Option<f64> {
        match self.0 {
            JsVariant::Integer32(value) => Some(value.into()),
            JsVariant::Float64(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self.0, JsVariant::String(_))
    }

    pub fn as_string(&self) -> Option<JsString> {
        match &self.0 {
            JsVariant::String(text) => Some(text.clone()),
            _ => None,
        }
    }

    pub fn is_boolean(&self) -> bool {
        matches!(self.0, JsVariant::Boolean(_))
    }

    pub fn as_boolean(&self) -> Option<bool> {
        match self.0 {
            JsVariant::Boolean(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_bigint(&self) -> bool {
        matches!(self.0, JsVariant::BigInt(_))
    }

    pub fn as_bigint(&self) -> Option<JsBigInt> {
        match &self.0 {
            JsVariant::BigInt(value) => Some(value.clone()),
            _ => None,
        }
    }

    pub fn to_boolean(&self) -> bool {
        match &self.0 {
            JsVariant::Null | JsVariant::Undefined => false,
            JsVariant::Boolean(value) => *value,
            JsVariant::String(text) => !text.is_empty(),
            JsVariant::Float64(value) => *value != 0.0 && !value.is_nan(),
            JsVariant::Integer32(value) => *value != 0,
            JsVariant::BigInt(value) => &*value.0 != "0",
            JsVariant::Object(_) | JsVariant::Symbol(_) => true,
        }
    }

    pub fn to_string(&self, context: &mut Context<'_>) -> JsResult<JsString> {
        match &self.0 {
            JsVariant::String(text) => Ok(text.clone()),
            JsVariant::Undefined => Ok(js_string!("undefined")),
            JsVariant::Null => Ok(js_string!("null")),
            JsVariant::Boolean(true) => Ok(js_string!("true")),
            JsVariant::Boolean(false) => Ok(js_string!("false")),
            _ => {
                let value = context.op(|context| {
                    let value = context.lower(self)?;
                    let text = context.cx().to_string(value);
                    context.lift_result(text)
                })?;
                Ok(value.as_string().unwrap_or_default())
            }
        }
    }

    pub fn to_object(&self, context: &mut Context<'_>) -> JsResult<JsObject> {
        if let JsVariant::Object(object) = &self.0 {
            return Ok(object.clone());
        }
        context.op(|context| {
            let value = context.lower(self)?;
            let object = context.cx().to_object(value);
            context.lift_object_result(object)
        })
    }

    pub fn to_number(&self, context: &mut Context<'_>) -> JsResult<f64> {
        match &self.0 {
            JsVariant::Float64(value) => Ok(*value),
            JsVariant::Integer32(value) => Ok(f64::from(*value)),
            JsVariant::Undefined => Ok(f64::NAN),
            JsVariant::Null | JsVariant::Boolean(false) => Ok(0.0),
            JsVariant::Boolean(true) => Ok(1.0),
            _ => context.op(|context| {
                let value = context.lower(self)?;
                let number = context.cx().to_number(value);
                number.map_err(|thrown| context.thrown(thrown))
            }),
        }
    }

    pub fn to_property_key(&self, context: &mut Context<'_>) -> JsResult<PropertyKey> {
        match &self.0 {
            JsVariant::String(text) => Ok(text.clone().into()),
            JsVariant::Symbol(symbol) => Ok(symbol.clone().into()),
            JsVariant::Integer32(value) if *value >= 0 => Ok((*value as u32).into()),
            JsVariant::Object(_) => context.op(|context| {
                let value = context.lower(self)?;
                let key = context.cx().to_property_key(value);
                let key = key.map_err(|thrown| context.thrown(thrown))?;
                Ok(context.lift_key(key))
            }),
            _ => Ok(self.to_string(context)?.into()),
        }
    }

    pub fn to_i32(&self, context: &mut Context<'_>) -> JsResult<i32> {
        Ok(self.to_u32(context)? as i32)
    }

    pub fn to_u32(&self, context: &mut Context<'_>) -> JsResult<u32> {
        if let JsVariant::Integer32(value) = self.0 {
            return Ok(value as u32);
        }
        Ok(wrap_integer(self.to_number(context)?, 32) as u32)
    }

    pub fn to_uint16(&self, context: &mut Context<'_>) -> JsResult<u16> {
        Ok(self.to_u32(context)? as u16)
    }

    pub fn to_int16(&self, context: &mut Context<'_>) -> JsResult<i16> {
        Ok(self.to_u32(context)? as i16)
    }

    pub fn to_uint8(&self, context: &mut Context<'_>) -> JsResult<u8> {
        Ok(self.to_u32(context)? as u8)
    }

    pub fn to_int8(&self, context: &mut Context<'_>) -> JsResult<i8> {
        Ok(self.to_u32(context)? as i8)
    }

    /// `ToLength`.
    pub fn to_length(&self, context: &mut Context<'_>) -> JsResult<u64> {
        let number = self.to_number(context)?;
        // `as` saturates and sends NaN to zero.
        Ok((number.trunc().max(0.0) as u64).min((1 << 53) - 1))
    }

    /// `ToIndex`.
    pub fn to_index(&self, context: &mut Context<'_>) -> JsResult<u64> {
        if self.is_undefined() {
            return Ok(0);
        }
        let number = self.to_number(context)?;
        let integer = if number.is_nan() { 0.0 } else { number.trunc() };
        if (0.0..=9_007_199_254_740_991.0).contains(&integer) {
            Ok(integer as u64)
        } else {
            Err(JsNativeError::range()
                .with_message("index must be between 0 and 2^53 - 1")
                .into())
        }
    }

    pub fn to_integer_or_infinity(&self, context: &mut Context<'_>) -> JsResult<IntegerOrInfinity> {
        Ok(self.to_number(context)?.into())
    }

    pub fn strict_equals(&self, other: &Self) -> bool {
        self == other
    }

    pub fn type_of(&self) -> &'static str {
        match &self.0 {
            JsVariant::Null => "object",
            JsVariant::Undefined => "undefined",
            JsVariant::Boolean(_) => "boolean",
            JsVariant::String(_) => "string",
            JsVariant::Float64(_) | JsVariant::Integer32(_) => "number",
            JsVariant::BigInt(_) => "bigint",
            JsVariant::Object(object) if object.is_callable() => "function",
            JsVariant::Object(_) => "object",
            JsVariant::Symbol(_) => "symbol",
        }
    }

    pub fn js_type_of(&self) -> JsString {
        JsString::from_static(self.type_of())
    }

    /// The value for a person, without running script.
    pub fn display(&self) -> ValueDisplay<'_> {
        ValueDisplay(self)
    }
}

/// `ToIntN`/`ToUintN`, in the low bits.
fn wrap_integer(number: f64, bits: u32) -> u64 {
    if !number.is_finite() {
        return 0;
    }
    let modulus = 2f64.powi(bits as i32);
    number.trunc().rem_euclid(modulus) as u64
}

/// `ToIntegerOrInfinity`'s result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntegerOrInfinity {
    NegativeInfinity,
    Integer(i64),
    PositiveInfinity,
}

impl From<f64> for IntegerOrInfinity {
    fn from(number: f64) -> Self {
        if number == f64::INFINITY {
            IntegerOrInfinity::PositiveInfinity
        } else if number == f64::NEG_INFINITY {
            IntegerOrInfinity::NegativeInfinity
        } else {
            IntegerOrInfinity::Integer(number as i64)
        }
    }
}

/// [`JsValue::display`].
pub struct ValueDisplay<'a>(&'a JsValue);

impl fmt::Display for ValueDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0.0 {
            JsVariant::Null => f.write_str("null"),
            JsVariant::Undefined => f.write_str("undefined"),
            JsVariant::Boolean(value) => value.fmt(f),
            JsVariant::String(text) => write!(f, "\"{}\"", text.to_std_string_escaped()),
            JsVariant::Float64(value) => {
                f.write_str(&quickjs_oxide::engine::api::number_to_string(*value))
            }
            JsVariant::Integer32(value) => value.fmt(f),
            JsVariant::BigInt(value) => write!(f, "{value}n"),
            JsVariant::Object(object) if object.is_callable() => f.write_str("[Function]"),
            JsVariant::Object(object) if object.is_array() => f.write_str("[Array]"),
            JsVariant::Object(_) => f.write_str("[object Object]"),
            JsVariant::Symbol(symbol) => fmt::Debug::fmt(symbol, f),
        }
    }
}

impl fmt::Debug for JsValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.display(), f)
    }
}

/// `IsStrictlyEqual`.
impl PartialEq for JsValue {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (JsVariant::Null, JsVariant::Null) | (JsVariant::Undefined, JsVariant::Undefined) => {
                true
            }
            (JsVariant::Boolean(a), JsVariant::Boolean(b)) => a == b,
            (JsVariant::String(a), JsVariant::String(b)) => a == b,
            (JsVariant::BigInt(a), JsVariant::BigInt(b)) => a == b,
            (JsVariant::Object(a), JsVariant::Object(b)) => a == b,
            (JsVariant::Symbol(a), JsVariant::Symbol(b)) => a == b,
            _ => match (self.as_number(), other.as_number()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }
}

macro_rules! from {
    ($($type:ty => |$value:ident| $body:expr;)*) => {$(
        impl From<$type> for JsValue {
            fn from($value: $type) -> Self {
                JsValue($body)
            }
        }
    )*};
}

from! {
    () => |_value| JsVariant::Undefined;
    bool => |value| JsVariant::Boolean(value);
    i8 => |value| JsVariant::Integer32(value.into());
    u8 => |value| JsVariant::Integer32(value.into());
    i16 => |value| JsVariant::Integer32(value.into());
    u16 => |value| JsVariant::Integer32(value.into());
    i32 => |value| JsVariant::Integer32(value);
    u32 => |value| number(value.into());
    i64 => |value| number(value as f64);
    u64 => |value| number(value as f64);
    isize => |value| number(value as f64);
    usize => |value| number(value as f64);
    f32 => |value| number(value.into());
    f64 => |value| number(value);
    JsString => |value| JsVariant::String(value);
    &JsString => |value| JsVariant::String(value.clone());
    JsSymbol => |value| JsVariant::Symbol(value);
    JsBigInt => |value| JsVariant::BigInt(value);
    JsVariant => |value| value;
}

/// A number as an integer when it is one (`-0` is not).
fn number(value: f64) -> JsVariant {
    let integer = value as i32;
    if f64::from(integer) == value && (integer != 0 || value.is_sign_positive()) {
        JsVariant::Integer32(integer)
    } else {
        JsVariant::Float64(value)
    }
}

impl<T: 'static> From<JsObject<T>> for JsValue {
    fn from(object: JsObject<T>) -> Self {
        JsValue(JsVariant::Object(object.upcast()))
    }
}

impl<T: 'static> From<&JsObject<T>> for JsValue {
    fn from(object: &JsObject<T>) -> Self {
        object.clone().into()
    }
}

impl From<&JsValue> for JsValue {
    fn from(value: &JsValue) -> Self {
        value.clone()
    }
}

impl<T: Into<JsValue>> From<Option<T>> for JsValue {
    fn from(value: Option<T>) -> Self {
        value.map_or_else(JsValue::null, Into::into)
    }
}

impl Finalize for JsValue {}

impl Trace for JsValue {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        match &self.0 {
            JsVariant::Object(object) => object.trace(tracer),
            JsVariant::Symbol(symbol) => symbol.trace(tracer),
            _ => {}
        }
    }

    fn run_finalizer(&self) {}
}

impl Finalize for JsSymbol {}

impl Trace for JsSymbol {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if let SymbolRepr::Heap(root, _) = &self.0 {
            tracer.host().rooted(root);
        }
    }

    fn run_finalizer(&self) {}
}

impl Finalize for JsBigInt {}

impl Trace for JsBigInt {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
    fn run_finalizer(&self) {}
}

/// Missing arguments read as `undefined`.
pub trait JsArgs {
    fn get_or_undefined(&self, index: usize) -> &JsValue;
}

impl JsArgs for [JsValue] {
    fn get_or_undefined(&self, index: usize) -> &JsValue {
        const UNDEFINED: &JsValue = &JsValue::undefined();
        self.get(index).unwrap_or(UNDEFINED)
    }
}

/// The core value of a primitive that needs no allocation.
pub(crate) fn immediate(value: &JsVariant) -> Option<Value> {
    Some(match value {
        JsVariant::Null => Value::NULL,
        JsVariant::Undefined => Value::UNDEFINED,
        JsVariant::Boolean(value) => Value::bool(*value),
        JsVariant::Float64(value) => Value::number(*value),
        JsVariant::Integer32(value) => Value::int32(*value),
        _ => return None,
    })
}
