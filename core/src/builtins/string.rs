//! `String`: the constructor, `fromCharCode`, `fromCodePoint`, `raw`, and every
//! `String.prototype` method including the Annex B HTML methods, `substr` and
//! the `trimLeft`/`trimRight` aliases. `match`, `matchAll`, `replace`,
//! `replaceAll`, `search` and `split` delegate to their argument's `Symbol`
//! method first. `localeCompare` is QuickJS's code-unit comparison; the locale
//! case mappings are the plain ones.

use crate::ErrorKind;
use crate::vm::wording;
use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use super::text_search::{Search, occurs_at};
use super::{
    Native, install_constructor, link_constructor, methods, string_repr, string_units, this_string,
    to_string_id,
};
use crate::heap::HeapError;
use crate::heap::object::ObjectKind;
use crate::heap::string::{StringRepr, UnitSlice};
use crate::runtime::{Intrinsic, Names};
use crate::shape::PropertyFlags;
use crate::value::{Kind, ObjectId, StringId, Value};
use crate::vm::native::CallSite;
use crate::vm::object as internal;
use crate::vm::{Cx, Throw, error, number, ops};

/// QuickJS's string length limit.
pub(crate) const MAX_STRING: usize = (1 << 30) - 1;

pub(super) fn install(cx: &mut Cx<'_>) -> Result<(), HeapError> {
    let prototype = cx.realm.intrinsic(Intrinsic::StringPrototype);
    // QuickJS's `js_string_funcs` and `js_string_proto_funcs`, in order;
    // `normalize` and `localeCompare` follow the constructor link
    // (`JS_AddIntrinsicStringNormalize`).
    let string = install_constructor(cx, Native::StringConstructor)?;
    cx.set_intrinsic(Intrinsic::String, string);
    methods(
        cx,
        string,
        &[
            Native::StringFromCharCode,
            Native::StringFromCodePoint,
            Native::StringRaw,
        ],
    )?;
    let names = cx.realm.names;
    // A String exotic object's `length` (10.4.3.4 StringCreate).
    cx.heap.add_property(
        prototype,
        Names::key(names.length),
        PropertyFlags::data(false, false, false),
        Value::int32(0),
    )?;
    methods(
        cx,
        prototype,
        &[
            Native::StringAt,
            Native::StringCharCodeAt,
            Native::StringCharAt,
            Native::StringConcat,
            Native::StringCodePointAt,
            Native::StringIsWellFormed,
            Native::StringToWellFormed,
            Native::StringIndexOf,
            Native::StringLastIndexOf,
            Native::StringIncludes,
            Native::StringEndsWith,
            Native::StringStartsWith,
            Native::StringMatch,
            Native::StringMatchAll,
            Native::StringSearch,
            Native::StringSplit,
            Native::StringSubstring,
            Native::StringSubstr,
            Native::StringSlice,
            Native::StringRepeat,
            Native::StringReplace,
            Native::StringReplaceAll,
            Native::StringPadEnd,
            Native::StringPadStart,
            Native::StringTrim,
            Native::StringTrimEnd,
        ],
    )?;
    // `trimRight` and `trimLeft` are the same function objects as `trimEnd`
    // and `trimStart` (`JS_ALIAS_DEF`).
    alias(cx, prototype, "trimRight", "trimEnd")?;
    methods(cx, prototype, &[Native::StringTrimStart])?;
    alias(cx, prototype, "trimLeft", "trimStart")?;
    methods(
        cx,
        prototype,
        &[
            Native::StringToString,
            Native::StringValueOf,
            Native::StringToLowerCase,
            Native::StringToUpperCase,
            Native::StringToLocaleLowerCase,
            Native::StringToLocaleUpperCase,
            Native::StringAnchor,
            Native::StringBig,
            Native::StringBlink,
            Native::StringBold,
            Native::StringFixed,
            Native::StringFontcolor,
            Native::StringFontsize,
            Native::StringItalics,
            Native::StringLink,
            Native::StringSmall,
            Native::StringStrike,
            Native::StringSub,
            Native::StringSup,
        ],
    )?;
    let iterator = cx.realm.symbols.iterator;
    super::symbol_method(
        cx,
        prototype,
        iterator,
        Native::StringIterator,
        PropertyFlags::data(true, false, true),
    )?;
    link_constructor(cx, string, prototype)?;
    methods(
        cx,
        prototype,
        &[Native::StringNormalize, Native::StringLocaleCompare],
    )
}

/// Defines `alias` on `object` as the function already at `name`.
fn alias(
    cx: &mut Cx<'_>,
    object: ObjectId,
    alias: &'static str,
    name: &str,
) -> Result<(), HeapError> {
    let key = cx.heap.property_key(name)?;
    let (slot, _) = cx.heap.lookup_own(object, key).expect("the method");
    let function = cx.heap.get_slot(object, slot);
    super::define(cx, object, alias, function, super::hidden())
}

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

fn units(cx: &mut Cx<'_>, string: StringId) -> Result<Vec<u16>, Throw> {
    ops::try_units(cx, string)
}

fn length(cx: &Cx<'_>, string: StringId) -> usize {
    cx.heap.string_len(string)
}

/// A copy of `string[start..end]`, keeping the one-byte representation.
pub(crate) fn substring_value(
    cx: &mut Cx<'_>,
    string: StringId,
    start: usize,
    end: usize,
) -> Result<Value, Throw> {
    if start == 0 && end == length(cx, string) {
        return Ok(Value::string(string));
    }
    if let Some(slice) = cx.heap.slice_string(string, start, end) {
        return string_repr(cx, slice);
    }
    if end - start == 1 {
        // The atoms of single units are kept.
        let unit = cx.heap.string(string).repr().unit(start);
        return cx
            .heap
            .unit_atom(unit)
            .map(Value::string)
            .map_err(|error| error::heap_error(cx, error));
    }
    cx.heap.vm.work(end - start);
    let repr = match cx.heap.string(string).repr().view() {
        UnitSlice::OneByte(bytes) => StringRepr::OneByte(bytes[start..end].into()),
        UnitSlice::TwoByte(units) => StringRepr::from_units(&units[start..end]),
    };
    string_repr(cx, repr)
}

/// `ToIntegerOrInfinity(arg)` (with the `Int32` case inline).
fn integer(cx: &mut Cx<'_>, value: Value) -> Result<f64, Throw> {
    internal::to_integer_or_infinity(cx, value)
}

/// `String(value)`: `ToString`, with a symbol's description when called;
/// `new String(value)` wraps the string.
pub(super) fn constructor(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = if site.argc == 0 {
        Value::string(cx.realm.names.empty)
    } else {
        let value = site.arg(cx, 0);
        match value.as_symbol() {
            Some(symbol) if !site.construct => {
                return super::symbol::descriptive_string(cx, symbol);
            }
            _ => ops::to_string(cx, value)?,
        }
    };
    if !site.construct {
        return Ok(string);
    }
    root(cx, string);
    let prototype =
        internal::prototype_from_constructor(cx, site.new_target, Intrinsic::StringPrototype)?;
    internal::wrap(cx, ObjectKind::StringWrapper, string, prototype).map(Value::object)
}

pub(super) fn from_char_code(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let mut text = Vec::with_capacity(site.argc);
    for index in 0..site.argc {
        let code = site.arg(cx, index);
        let code = match code.as_int32() {
            Some(code) => code as u16,
            None => number::to_uint32(ops::to_number(cx, code)?) as u16,
        };
        text.push(code);
    }
    string_units(cx, &text)
}

pub(super) fn from_code_point(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let mut text = Vec::with_capacity(site.argc);
    for index in 0..site.argc {
        let code = site.arg(cx, index);
        let code = ops::to_number(cx, code)?;
        if crate::float::fract(code) != 0.0 || !(0.0..=1_114_111.0).contains(&code) {
            return Err(error::worded_kind(
                cx,
                ErrorKind::Range,
                "invalid code point",
                |cx| {
                    format!(
                        "Invalid code point {}",
                        wording::shown(cx, Value::number(code))
                    )
                },
            ));
        }
        push_code_point(&mut text, code as u32);
    }
    string_units(cx, &text)
}

fn push_code_point(text: &mut Vec<u16>, code: u32) {
    if code < 0x10000 {
        text.push(code as u16);
    } else {
        let adjusted = code - 0x10000;
        text.push(0xD800 | (adjusted >> 10) as u16);
        text.push(0xDC00 | (adjusted & 0x3FF) as u16);
    }
}

/// A string being concatenated: one byte a unit until a part needs two.
pub(super) enum Text {
    OneByte(Vec<u8>),
    TwoByte(Vec<u16>),
}

impl Text {
    pub(super) const fn new() -> Text {
        Text::OneByte(Vec::new())
    }

    fn len(&self) -> usize {
        match self {
            Text::OneByte(bytes) => bytes.len(),
            Text::TwoByte(units) => units.len(),
        }
    }

    /// Appends `string`; the text is a string at most.
    pub(super) fn append(&mut self, cx: &mut Cx<'_>, string: StringId) -> Result<(), Throw> {
        let length = cx.heap.string_len(string);
        self.append_range(cx, string, 0, length)
    }

    /// Room for `length` more units, of two bytes each when `wide`.
    fn admit(
        &mut self,
        cx: &mut Cx<'_>,
        length: usize,
        wide: bool,
        keep: &[Value],
    ) -> Result<(), Throw> {
        if self.len() + length > MAX_STRING {
            return Err(error::string_too_long(cx));
        }
        cx.heap.vm.work(length);
        if let Text::OneByte(bytes) = self
            && wide
        {
            let mut units = Vec::new();
            error::reserve(cx, &mut units, bytes.len() + length, keep)?;
            units.extend(bytes.iter().map(|&byte| u16::from(byte)));
            *self = Text::TwoByte(units);
        }
        match self {
            Text::OneByte(bytes) => error::reserve(cx, bytes, length, keep),
            Text::TwoByte(units) => error::reserve(cx, units, length, keep),
        }
    }

    /// Appends `string[start..end]`.
    pub(super) fn append_range(
        &mut self,
        cx: &mut Cx<'_>,
        string: StringId,
        start: usize,
        end: usize,
    ) -> Result<(), Throw> {
        if start == end {
            return Ok(());
        }
        let wide = match cx.heap.string(string).repr().view() {
            UnitSlice::OneByte(_) => false,
            UnitSlice::TwoByte(units) => units[start..end].iter().any(|&unit| unit > 0xFF),
        };
        self.admit(cx, end - start, wide, &[Value::string(string)])?;
        match (self, cx.heap.string(string).repr().view()) {
            (Text::OneByte(bytes), UnitSlice::OneByte(more)) => {
                bytes.extend_from_slice(&more[start..end]);
            }
            (Text::OneByte(bytes), UnitSlice::TwoByte(more)) => {
                bytes.extend(more[start..end].iter().map(|&unit| unit as u8));
            }
            (Text::TwoByte(units), UnitSlice::OneByte(more)) => {
                units.extend(more[start..end].iter().map(|&byte| u16::from(byte)));
            }
            (Text::TwoByte(units), UnitSlice::TwoByte(more)) => {
                units.extend_from_slice(&more[start..end]);
            }
        }
        Ok(())
    }

    /// Appends ASCII text the engine made: digits or a fixed name.
    pub(super) fn append_ascii(&mut self, cx: &mut Cx<'_>, text: &str) -> Result<(), Throw> {
        debug_assert!(text.is_ascii());
        if self.len() + text.len() > MAX_STRING {
            return Err(error::string_too_long(cx));
        }
        match self {
            Text::OneByte(bytes) => {
                error::reserve(cx, bytes, text.len(), &[])?;
                bytes.extend_from_slice(text.as_bytes());
            }
            Text::TwoByte(units) => {
                error::reserve(cx, units, text.len(), &[])?;
                units.extend(text.bytes().map(u16::from));
            }
        }
        Ok(())
    }

    pub(super) fn finish(self, cx: &mut Cx<'_>) -> Result<Value, Throw> {
        string_repr(
            cx,
            match self {
                Text::OneByte(bytes) => StringRepr::OneByte(bytes.into()),
                Text::TwoByte(units) => StringRepr::TwoByte(units.into()),
            },
        )
    }
}

/// Appends `string` to a text being built, which is a string at most.
pub(crate) fn append(cx: &mut Cx<'_>, text: &mut Vec<u16>, string: StringId) -> Result<(), Throw> {
    let length = cx.heap.string_len(string);
    if text.len() + length > MAX_STRING {
        return Err(error::string_too_long(cx));
    }
    error::reserve(cx, text, length, &[Value::string(string)])?;
    cx.heap.vm.work(length);
    text.extend(cx.heap.string(string).repr().units());
    Ok(())
}

/// [`append`] of units already copied out.
pub(crate) fn extend_text(
    cx: &mut Cx<'_>,
    text: &mut Vec<u16>,
    units: &[u16],
) -> Result<(), Throw> {
    if text.len() + units.len() > MAX_STRING {
        return Err(error::string_too_long(cx));
    }
    error::reserve(cx, text, units.len(), &[])?;
    cx.heap.vm.work(units.len());
    text.extend_from_slice(units);
    Ok(())
}

/// `String.raw(template, ...substitutions)`.
pub(super) fn raw(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let template = site.arg(cx, 0);
    let cooked = internal::to_object(cx, template)?;
    root(cx, Value::object(cooked));
    let raw = internal::get_property(cx, cooked, Names::key(cx.realm.names.raw))?;
    let raw = internal::to_object(cx, raw)?;
    root(cx, Value::object(raw));
    let literal_count = internal::length_of_array_like(cx, raw)?;
    let mut text = Vec::new();
    let mut index = 0u64;
    while index < literal_count {
        let key = internal::number_key(cx, index as f64)?;
        let segment = internal::get_property(cx, raw, key)?;
        let segment = to_string_id(cx, segment)?;
        error::tick(cx)?;
        append(cx, &mut text, segment)?;
        if index + 1 == literal_count {
            break;
        }
        if (index as usize + 1) < site.argc {
            let substitution = site.arg(cx, index as usize + 1);
            let substitution = to_string_id(cx, substitution)?;
            append(cx, &mut text, substitution)?;
        }
        index += 1;
    }
    string_units(cx, &text)
}

// ---- characters ----

pub(super) fn at(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let length = length(cx, string) as f64;
    let index = site.arg(cx, 0);
    let relative = integer(cx, index)?;
    let index = if relative >= 0.0 {
        relative
    } else {
        length + relative
    };
    if index < 0.0 || index >= length {
        return Ok(Value::UNDEFINED);
    }
    let unit = cx.heap.string(string).repr().unit(index as usize);
    string_units(cx, &[unit])
}

pub(super) fn char_at(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let position = site.arg(cx, 0);
    let position = integer(cx, position)?;
    let length = length(cx, string);
    if position < 0.0 || position >= length as f64 {
        return Ok(Value::string(cx.realm.names.empty));
    }
    let unit = cx.heap.string(string).repr().unit(position as usize);
    string_units(cx, &[unit])
}

pub(super) fn char_code_at(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let position = site.arg(cx, 0);
    let position = match position.as_int32() {
        Some(position) => f64::from(position),
        None => integer(cx, position)?,
    };
    let repr = &cx.heap.string(string).repr();
    if position < 0.0 || position >= repr.len() as f64 {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::int32(i32::from(repr.unit(position as usize))))
}

pub(super) fn code_point_at(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let position = site.arg(cx, 0);
    let position = integer(cx, position)?;
    let repr = &cx.heap.string(string).repr();
    if position < 0.0 || position >= repr.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let at = position as usize;
    let first = repr.unit(at);
    if (0xD800..0xDC00).contains(&first) && at + 1 < repr.len() {
        let second = repr.unit(at + 1);
        if (0xDC00..0xE000).contains(&second) {
            let code = 0x10000 + ((u32::from(first) - 0xD800) << 10) + (u32::from(second) - 0xDC00);
            return Ok(Value::int32(code as i32));
        }
    }
    Ok(Value::int32(i32::from(first)))
}

// ---- searching ----

pub(super) fn index_of(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let search = site.arg(cx, 0);
    let search = to_string_id(cx, search)?;
    let position = site.arg(cx, 1);
    let position = integer(cx, position)?;
    let from = position.clamp(0.0, length(cx, string) as f64) as usize;
    let found = Search::new(cx, string, search)?.first(cx, from)?;
    Ok(Value::int32(found.map_or(-1, |at| at as i32)))
}

pub(super) fn last_index_of(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let search = site.arg(cx, 0);
    let search = to_string_id(cx, search)?;
    let position = site.arg(cx, 1);
    let position = ops::to_number(cx, position)?;
    let position = if position.is_nan() {
        f64::INFINITY
    } else {
        crate::float::trunc(position)
    };
    let from = position.clamp(0.0, length(cx, string) as f64) as usize;
    let found = Search::new(cx, string, search)?.last(cx, from)?;
    Ok(Value::int32(found.map_or(-1, |at| at as i32)))
}

/// A search string argument that must not be a regular expression
/// (`includes`, `startsWith`, `endsWith`).
fn plain_search(cx: &mut Cx<'_>, value: Value) -> Result<StringId, Throw> {
    if let Some(object) = value.as_object() {
        let key = crate::runtime::WellKnown::key(cx.realm.symbols.match_);
        let matcher = internal::get_property(cx, object, key)?;
        let is_regexp = if matcher.is_undefined() {
            cx.heap.object_kind(object) == ObjectKind::RegExp
        } else {
            ops::to_boolean(cx.heap, matcher)
        };
        if is_regexp {
            return Err(error::type_error(cx, "regexp not supported"));
        }
    }
    to_string_id(cx, value)
}

pub(super) fn includes(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let search = site.arg(cx, 0);
    let search = plain_search(cx, search)?;
    let position = site.arg(cx, 1);
    let position = integer(cx, position)?;
    let from = position.clamp(0.0, length(cx, string) as f64) as usize;
    let found = Search::new(cx, string, search)?.first(cx, from)?;
    Ok(Value::bool(found.is_some()))
}

pub(super) fn starts_with(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let search = site.arg(cx, 0);
    let search = plain_search(cx, search)?;
    let position = site.arg(cx, 1);
    let position = integer(cx, position)?;
    let start = position.clamp(0.0, length(cx, string) as f64) as usize;
    Ok(Value::bool(occurs_at(cx, string, search, start)))
}

pub(super) fn ends_with(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let search = site.arg(cx, 0);
    let search = plain_search(cx, search)?;
    let length = length(cx, string);
    let end_position = site.arg(cx, 1);
    let end = if end_position.is_undefined() {
        length
    } else {
        integer(cx, end_position)?.clamp(0.0, length as f64) as usize
    };
    let start = end.checked_sub(cx.heap.string_len(search));
    Ok(Value::bool(
        start.is_some_and(|start| occurs_at(cx, string, search, start)),
    ))
}

// ---- extraction ----

pub(super) fn slice(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let length = length(cx, string) as f64;
    let relative = |value: f64| {
        if value < 0.0 {
            (length + value).max(0.0)
        } else {
            value.min(length)
        }
    };
    let start = site.arg(cx, 0);
    let start = relative(integer(cx, start)?) as usize;
    let end = site.arg(cx, 1);
    let end = if end.is_undefined() {
        length as usize
    } else {
        relative(integer(cx, end)?) as usize
    };
    substring_value(cx, string, start, end.max(start))
}

pub(super) fn substring(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let length = length(cx, string);
    let clamp = |value: f64| value.clamp(0.0, length as f64) as usize;
    let start = site.arg(cx, 0);
    let start = clamp(integer(cx, start)?);
    let end = site.arg(cx, 1);
    let end = if end.is_undefined() {
        length
    } else {
        clamp(integer(cx, end)?)
    };
    substring_value(cx, string, start.min(end), start.max(end))
}

pub(super) fn substr(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let length = length(cx, string) as f64;
    let start = site.arg(cx, 0);
    let start = integer(cx, start)?;
    let start = if start < 0.0 {
        (length + start).max(0.0)
    } else {
        start.min(length)
    };
    let count = site.arg(cx, 1);
    let count = if count.is_undefined() {
        length
    } else {
        integer(cx, count)?
    };
    let end = (start + count).clamp(start, length);
    substring_value(cx, string, start as usize, end as usize)
}

pub(super) fn concat(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let mut text = Text::new();
    text.append(cx, string)?;
    for index in 0..site.argc {
        let part = site.arg(cx, index);
        if let Some(number) = part.as_int32() {
            text.append_ascii(cx, ops::int32_digits(number, &mut [0; 11]))?;
            continue;
        }
        let part = to_string_id(cx, part)?;
        text.append(cx, part)?;
    }
    text.finish(cx)
}

pub(super) fn repeat(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let given = site.arg(cx, 0);
    let count = integer(cx, given)?;
    // 22.1.3.18: a negative or infinite count; a long result is the string
    // length limit.
    if count < 0.0 || count == f64::INFINITY {
        return Err(error::worded_kind(
            cx,
            ErrorKind::Range,
            "invalid repeat count",
            |cx| format!("Invalid count value: {}", wording::shown(cx, given)),
        ));
    }
    let len = length(cx, string);
    if len == 0 || count == 0.0 {
        return Ok(Value::string(cx.realm.names.empty));
    }
    if len as f64 * count > MAX_STRING as f64 {
        return Err(error::range_error(cx, "invalid string length"));
    }
    if count == 1.0 {
        return Ok(Value::string(string));
    }
    cx.heap.vm.work(len * count as usize);
    cx.heap
        .join_strings([(string, len * count as usize)])
        .map(Value::string)
        .map_err(|e| error::heap_error(cx, e))
}

fn pad(cx: &mut Cx<'_>, site: CallSite, at_start: bool) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let max = site.arg(cx, 0);
    let max = internal::to_length(cx, max)?;
    let length = length(cx, string) as u64;
    if max <= length {
        return Ok(Value::string(string));
    }
    let filler = site.arg(cx, 1);
    let filler = if filler.is_undefined() {
        cx.heap.intern(" ").map_err(|e| error::heap_error(cx, e))?
    } else {
        to_string_id(cx, filler)?
    };
    if cx.heap.string_len(filler) == 0 {
        return Ok(Value::string(string));
    }
    if max > MAX_STRING as u64 {
        return Err(error::range_error(cx, "invalid string length"));
    }
    if max == 1 {
        return string_units(cx, &[cx.heap.string(filler).repr().unit(0)]);
    }
    cx.heap.vm.work(max as usize);
    let fill = (filler, (max - length) as usize);
    let text = (string, length as usize);
    cx.heap
        .join_strings(if at_start { [fill, text] } else { [text, fill] })
        .map(Value::string)
        .map_err(|e| error::heap_error(cx, e))
}

pub(super) fn pad_start(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    pad(cx, site, true)
}

pub(super) fn pad_end(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    pad(cx, site, false)
}

/// The white space and line terminators `trim` removes.
pub(crate) fn is_trimmable(unit: u16) -> bool {
    matches!(
        unit,
        0x09 | 0x0A | 0x0B | 0x0C | 0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000
            ..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

fn trim_impl(cx: &mut Cx<'_>, site: CallSite, start: bool, end: bool) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let text = cx.heap.string(string).repr();
    let mut from = 0;
    let mut to = text.len();
    if start {
        while from < to && is_trimmable(text.unit(from)) {
            from += 1;
        }
    }
    if end {
        while to > from && is_trimmable(text.unit(to - 1)) {
            to -= 1;
        }
    }
    let blank = from + length(cx, string) - to;
    cx.heap.vm.work(blank);
    substring_value(cx, string, from, to)
}

pub(super) fn trim(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    trim_impl(cx, site, true, true)
}

pub(super) fn trim_start(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    trim_impl(cx, site, true, false)
}

pub(super) fn trim_end(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    trim_impl(cx, site, false, true)
}

pub(super) fn is_well_formed(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let text = units(cx, string)?;
    Ok(Value::bool(well_formed(&text).is_none()))
}

/// The index of the first lone surrogate, if any.
fn well_formed(text: &[u16]) -> Option<usize> {
    let mut at = 0;
    while at < text.len() {
        let unit = text[at];
        if (0xD800..0xDC00).contains(&unit) {
            if at + 1 < text.len() && (0xDC00..0xE000).contains(&text[at + 1]) {
                at += 2;
                continue;
            }
            return Some(at);
        }
        if (0xDC00..0xE000).contains(&unit) {
            return Some(at);
        }
        at += 1;
    }
    None
}

pub(super) fn to_well_formed(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let mut text = units(cx, string)?;
    if well_formed(&text).is_none() {
        return Ok(Value::string(string));
    }
    let mut at = 0;
    while at < text.len() {
        let unit = text[at];
        if (0xD800..0xDC00).contains(&unit)
            && at + 1 < text.len()
            && (0xDC00..0xE000).contains(&text[at + 1])
        {
            at += 2;
            continue;
        }
        if (0xD800..0xE000).contains(&unit) {
            text[at] = 0xFFFD;
        }
        at += 1;
    }
    string_units(cx, &text)
}

/// `localeCompare`: QuickJS compares code units (after `normalize`).
pub(super) fn locale_compare(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let that = site.arg(cx, 0);
    let that = to_string_id(cx, that)?;
    let normalize = |text: Vec<u16>| match oxide_regexp::unicode::normalize::normalize(
        &text[..],
        oxide_regexp::unicode::normalize::NormalizationForm::Nfc,
    ) {
        Ok(oxide_regexp::unicode::CodeUnitBuf::Latin1(bytes)) => {
            bytes.into_iter().map(u16::from).collect()
        }
        Ok(oxide_regexp::unicode::CodeUnitBuf::Utf16(units)) => units,
        Err(_) => text,
    };
    // Latin-1 text is in NFC as it is: its units give the order.
    if cx.heap.string_is_one_byte(string) && cx.heap.string_is_one_byte(that) {
        let compared = length(cx, string).min(length(cx, that));
        cx.heap.vm.work(compared);
        let a = cx.heap.string(string).repr().view();
        let b = cx.heap.string(that).repr().view();
        let (UnitSlice::OneByte(a), UnitSlice::OneByte(b)) = (a, b) else {
            unreachable!("one-byte strings");
        };
        return Ok(Value::int32(a.cmp(b) as i32));
    }
    let (a, b) = (units(cx, string)?, units(cx, that)?);
    error::scratch(cx, (a.len() + b.len()).saturating_mul(8), &[])?;
    let (a, b) = (normalize(a), normalize(b));
    Ok(Value::int32(match a.cmp(&b) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }))
}

pub(super) fn normalize(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    use oxide_regexp::unicode::normalize::NormalizationForm;
    let string = this_string(cx, &site)?;
    let form = site.arg(cx, 0);
    let form = if form.is_undefined() {
        NormalizationForm::Nfc
    } else {
        let form = to_string_id(cx, form)?;
        match cx.heap.string_text(form).as_str() {
            "NFC" => NormalizationForm::Nfc,
            "NFD" => NormalizationForm::Nfd,
            "NFKC" => NormalizationForm::Nfkc,
            "NFKD" => NormalizationForm::Nfkd,
            _ => return Err(error::range_error(cx, "bad normalization form")),
        }
    };
    // Latin-1 text is in NFC as it is.
    if form == NormalizationForm::Nfc && cx.heap.string_is_one_byte(string) {
        return Ok(Value::string(string));
    }
    let text = units(cx, string)?;
    error::scratch(cx, text.len().saturating_mul(8), &[])?;
    cx.heap.vm.work(text.len().saturating_mul(8));
    match oxide_regexp::unicode::normalize::normalize(&text[..], form) {
        Ok(oxide_regexp::unicode::CodeUnitBuf::Latin1(bytes)) => {
            string_repr(cx, StringRepr::OneByte(bytes.into()))
        }
        Ok(oxide_regexp::unicode::CodeUnitBuf::Utf16(units)) => string_units(cx, &units),
        Err(_) => Err(error::range_error(cx, "invalid string length")),
    }
}

// ---- the regular-expression protocol ----

/// `split(separator, limit)`.
pub(super) fn split(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let limit = site.arg(cx, 1);
    let symbol = cx.realm.symbols.split;
    if let Some(result) = super::regexp::delegate(cx, &site, symbol, &[limit])? {
        return Ok(result);
    }
    let string = this_string(cx, &site)?;
    let limit = if limit.is_undefined() {
        u32::MAX
    } else {
        number::to_uint32(ops::to_number(cx, limit)?)
    };
    let separator = site.arg(cx, 0);
    let separator = to_string_id(cx, separator)?;
    let array = internal::array_from_list(cx, &[])?;
    root(cx, Value::object(array));
    if limit == 0 {
        return Ok(Value::object(array));
    }
    let length = length(cx, string);
    if site.arg(cx, 0).is_undefined() {
        push_part(cx, array, string, 0, length)?;
    } else if cx.heap.string_len(separator) == 0 {
        split_units(cx, array, string, length.min(limit as usize))?;
    } else {
        let search = Search::new(cx, string, separator)?;
        let width = cx.heap.string_len(separator);
        let mut start = 0;
        let mut count = 0;
        while count < limit
            && let Some(at) = search.first(cx, start)?
        {
            push_part(cx, array, string, start, at)?;
            start = at + width;
            count += 1;
        }
        if count < limit {
            push_part(cx, array, string, start, length)?;
        }
    }
    Ok(Value::object(array))
}

/// Fills the rooted, empty result of `split('')` with the first `count`
/// units. Their atoms are kept, so the elements are stored directly.
fn split_units(
    cx: &mut Cx<'_>,
    array: ObjectId,
    string: StringId,
    count: usize,
) -> Result<(), Throw> {
    let count = count as u32;
    cx.heap
        .reserve_elements(array, count)
        .map_err(|error| error::heap_error(cx, error))?;
    cx.heap.set_array_length(array, count);
    let elements = cx.heap.header(array).elements();
    for at in 0..count {
        error::tick(cx)?;
        let unit = cx.heap.string(string).repr().unit(at as usize);
        let part = cx
            .heap
            .unit_atom(unit)
            .map_err(|error| error::heap_error(cx, error))?;
        cx.heap.values.set(elements, at, Value::string(part));
    }
    Ok(())
}

/// Appends `string[start..end]` to the rooted result of `split`.
fn push_part(
    cx: &mut Cx<'_>,
    array: ObjectId,
    string: StringId,
    start: usize,
    end: usize,
) -> Result<(), Throw> {
    error::tick(cx)?;
    let part = substring_value(cx, string, start, end)?;
    cx.heap
        .push_element(array, part)
        .map_err(|error| error::heap_error(cx, error))
}

const DOLLAR: u16 = b'$' as u16;

/// A named group's capture by name for `$<name>`: `None` when the
/// expression has no named groups (the pattern is literal), `Some(None)` for
/// an unknown name or a group that did not participate.
pub(crate) type NamedCapture<'a> = &'a dyn Fn(&[u16]) -> Option<Option<Vec<u16>>>;

/// `GetSubstitution`: the replacement text for a match of `matched` at
/// `position` in `string`, with the captures of a regular expression
/// (`None` for one that did not participate) and its named groups; `None`
/// when it would be longer than `room` or the host has no memory for it.
pub(crate) fn substitution(
    string: &[u16],
    position: usize,
    matched: &[u16],
    captures: &[Option<Vec<u16>>],
    named: NamedCapture<'_>,
    replacement: &[u16],
    room: usize,
) -> Option<Vec<u16>> {
    // The parts are added only while the result fits, and growth may fail:
    // short replacements can stand for a result of gigabytes.
    let append = |out: &mut Vec<u16>, part: &[u16]| -> Option<()> {
        if out.len() + part.len() > room {
            return None;
        }
        out.try_reserve(part.len()).ok()?;
        out.extend_from_slice(part);
        Some(())
    };
    let dollar = DOLLAR;
    let mut out = Vec::new();
    let mut at = 0;
    while at < replacement.len() {
        let unit = replacement[at];
        if unit != dollar || at + 1 == replacement.len() {
            append(&mut out, &[unit])?;
            at += 1;
            continue;
        }
        let next = replacement[at + 1];
        let digit = |unit: u16| (u16::from(b'0')..=u16::from(b'9')).contains(&unit);
        match next {
            _ if next == dollar => {
                append(&mut out, &[dollar])?;
                at += 2;
            }
            _ if next == u16::from(b'&') => {
                append(&mut out, matched)?;
                at += 2;
            }
            _ if next == u16::from(b'`') => {
                append(&mut out, &string[..position.min(string.len())])?;
                at += 2;
            }
            _ if next == u16::from(b'\'') => {
                let end = (position + matched.len()).min(string.len());
                append(&mut out, &string[end..])?;
                at += 2;
            }
            _ if digit(next) => {
                let first = usize::from(next - u16::from(b'0'));
                let two = replacement
                    .get(at + 2)
                    .filter(|&&unit| digit(unit))
                    .map(|&unit| first * 10 + usize::from(unit - u16::from(b'0')));
                let (index, width) = match two {
                    Some(index) if index >= 1 && index <= captures.len() => (index, 3),
                    _ => (first, 2),
                };
                if index >= 1 && index <= captures.len() {
                    if let Some(capture) = &captures[index - 1] {
                        append(&mut out, capture)?;
                    }
                    at += width;
                } else {
                    append(&mut out, &[dollar])?;
                    at += 1;
                }
            }
            _ if next == u16::from(b'<') => {
                let close = replacement[at + 2..]
                    .iter()
                    .position(|&unit| unit == u16::from(b'>'));
                match close.and_then(|close| {
                    named(&replacement[at + 2..at + 2 + close]).map(|value| (close, value))
                }) {
                    Some((close, value)) => {
                        if let Some(value) = value {
                            append(&mut out, &value)?;
                        }
                        at += close + 3;
                    }
                    None => {
                        append(&mut out, &[dollar])?;
                        at += 1;
                    }
                }
            }
            _ => {
                append(&mut out, &[dollar])?;
                at += 1;
            }
        }
    }
    (out.len() <= room).then_some(out)
}

/// `replace(searchValue, replaceValue)` and `replaceAll`: the argument's
/// `Symbol.replace` first; a string pattern replaces its first (or every)
/// occurrence.
fn replace_impl(cx: &mut Cx<'_>, site: CallSite, all: bool) -> Result<Value, Throw> {
    let pattern = site.arg(cx, 0);
    let replace_value = site.arg(cx, 1);
    if all && let Some(object) = pattern.as_object() {
        // `replaceAll` with a regular expression requires the `g` flag.
        super::regexp::check_global_flag(cx, object)?;
    }
    let symbol = cx.realm.symbols.replace;
    if let Some(result) = super::regexp::delegate(cx, &site, symbol, &[replace_value])? {
        return Ok(result);
    }
    let string = this_string(cx, &site)?;
    let search = to_string_id(cx, pattern)?;
    let functional = ops::is_callable(cx.heap, replace_value);
    let replacement = if functional {
        None
    } else {
        Some(to_string_id(cx, replace_value)?)
    };
    let width = cx.heap.string_len(search);
    let occurrences = Search::new(cx, string, search)?;
    let Some(mut position) = occurrences.first(cx, 0)? else {
        return Ok(Value::string(string));
    };
    // A replacement with `$` is a template, expanded from copies of all three texts.
    let template = match replacement {
        Some(text)
            if cx
                .heap
                .string(text)
                .repr()
                .units()
                .any(|unit| unit == DOLLAR) =>
        {
            Some((units(cx, string)?, units(cx, search)?, units(cx, text)?))
        }
        _ => None,
    };
    let length = length(cx, string);
    // What takes the place of the occurrence at `position`, when it is not
    // the replacement string itself.
    let expand = |cx: &mut Cx<'_>, position: usize| -> Result<StringId, Throw> {
        if let Some((text, matched, template)) = &template {
            let room = cx.heap.text_room();
            let replaced = substitution(text, position, matched, &[], &|_| None, template, room)
                .ok_or_else(|| error::string_too_long(cx))?;
            let replaced = string_units(cx, &replaced)?;
            Ok(replaced.as_string().expect("a string"))
        } else if let Some(replacement) = replacement {
            Ok(replacement)
        } else {
            let arguments = [
                Value::string(search),
                Value::int32(position as i32),
                Value::string(string),
            ];
            let value = crate::vm::call(cx, replace_value, Value::UNDEFINED, &arguments)?;
            to_string_id(cx, value)
        }
    };
    if !all {
        // One occurrence: join the parts, which makes a rope of a long
        // result and shares the units of the long parts.
        let replaced = expand(cx, position)?;
        root(cx, Value::string(replaced));
        let head = substring_value(cx, string, 0, position)?;
        root(cx, head);
        let head = ops::concat(cx, head.as_string().expect("a string"), replaced)?;
        root(cx, head);
        let tail = substring_value(cx, string, position + width, length)?;
        root(cx, tail);
        let [head, tail] = [head, tail].map(|part| part.as_string().expect("a string"));
        return ops::concat(cx, head, tail);
    }
    let mut out = Text::new();
    let mut end_of_last = 0;
    loop {
        error::tick(cx)?;
        out.append_range(cx, string, end_of_last, position)?;
        let replaced = expand(cx, position)?;
        out.append(cx, replaced)?;
        end_of_last = position + width;
        let next = position + width.max(1);
        if next > length {
            break;
        }
        match occurrences.first(cx, next)? {
            Some(at) => position = at,
            None => break,
        }
    }
    out.append_range(cx, string, end_of_last, length)?;
    out.finish(cx)
}

pub(super) fn replace(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    replace_impl(cx, site, false)
}

pub(super) fn replace_all(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    replace_impl(cx, site, true)
}

/// `match(regexp)`.
pub(super) fn match_(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let symbol = cx.realm.symbols.match_;
    super::regexp::string_match(cx, &site, symbol, false)
}

/// `matchAll(regexp)`: a regular expression must be global.
pub(super) fn match_all(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let symbol = cx.realm.symbols.match_all;
    super::regexp::string_match(cx, &site, symbol, true)
}

/// `search(regexp)`.
pub(super) fn search(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let symbol = cx.realm.symbols.search;
    super::regexp::string_match(cx, &site, symbol, false)
}

// ---- case ----

/// Case mapping: an ASCII pass, and the full Unicode mapping for the rest.
fn map_case(cx: &mut Cx<'_>, site: CallSite, upper: bool) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let repr = &cx.heap.string(string).repr();
    if let StringRepr::OneByte(bytes) = repr
        && bytes.is_ascii()
    {
        let changes = bytes.iter().any(|byte| {
            if upper {
                byte.is_ascii_lowercase()
            } else {
                byte.is_ascii_uppercase()
            }
        });
        if !changes {
            return Ok(Value::string(string));
        }
        let mapped: Box<[u8]> = bytes
            .iter()
            .map(|byte| {
                if upper {
                    byte.to_ascii_uppercase()
                } else {
                    byte.to_ascii_lowercase()
                }
            })
            .collect();
        return string_repr(cx, StringRepr::OneByte(mapped.into()));
    }
    let text = units(cx, string)?;
    error::scratch(cx, text.len().saturating_mul(4), &[])?;
    cx.heap.vm.work(text.len().saturating_mul(4));
    let mapped = if upper {
        super::case::to_upper(&text)
    } else {
        super::case::to_lower(&text)
    };
    match mapped {
        Some(mapped) => string_units(cx, &mapped),
        None => Err(error::string_too_long(cx)),
    }
}

pub(super) fn to_lower_case(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    map_case(cx, site, false)
}

pub(super) fn to_upper_case(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    map_case(cx, site, true)
}

/// `String.prototype.toString` and `valueOf` (`thisStringValue`).
pub(super) fn value_of(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = site.this(cx);
    match this.kind() {
        Kind::String => Ok(this),
        Kind::Object
            if cx.heap.object_kind(this.as_object().unwrap()) == ObjectKind::StringWrapper =>
        {
            Ok(cx.heap.internal_slot(this.as_object().unwrap(), 0))
        }
        // `%String.prototype%` is the wrapper of "" (kept ordinary).
        Kind::Object
            if this.as_object() == Some(cx.realm.intrinsic(Intrinsic::StringPrototype)) =>
        {
            Ok(Value::string(cx.realm.names.empty))
        }
        _ => Err(error::type_error(cx, "not a string")),
    }
}

// ---- Annex B HTML methods ----

/// `CreateHTML(string, tag, attribute, value)` (B.2.2.2.1).
fn html(
    cx: &mut Cx<'_>,
    site: CallSite,
    tag: &str,
    attribute: Option<&str>,
) -> Result<Value, Throw> {
    let string = this_string(cx, &site)?;
    let mut out: Vec<u16> = format!("<{tag}").encode_utf16().collect();
    if let Some(attribute) = attribute {
        // B.2.2.2.1 step 4: `ToString(value)` (undefined and null too).
        let value = site.arg(cx, 0);
        let value = to_string_id(cx, value)?;
        out.extend(format!(" {attribute}=\"").encode_utf16());
        for unit in cx.heap.string(value).repr().units() {
            if unit == u16::from(b'"') {
                out.extend("&quot;".encode_utf16());
            } else {
                out.push(unit);
            }
        }
        out.push(u16::from(b'"'));
    }
    out.push(u16::from(b'>'));
    out.extend(cx.heap.string(string).repr().units());
    out.extend(format!("</{tag}>").encode_utf16());
    string_units(cx, &out)
}

macro_rules! html_methods {
    ($($name:ident => $tag:expr, $attribute:expr;)*) => {
        $(
            pub(super) fn $name(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
                html(cx, site, $tag, $attribute)
            }
        )*
    };
}

html_methods! {
    anchor => "a", Some("name");
    big => "big", None;
    blink => "blink", None;
    bold => "b", None;
    fixed => "tt", None;
    fontcolor => "font", Some("color");
    fontsize => "font", Some("size");
    italics => "i", None;
    link => "a", Some("href");
    small => "small", None;
    strike => "strike", None;
    sub => "sub", None;
    sup => "sup", None;
}
