//! The legacy static properties of `RegExp` (`input`, `lastMatch`,
//! `lastParen`, `leftContext`, `rightContext` and `$1` to `$9`; the legacy
//! RegExp features proposal).
//!
//! A match costs four slot writes: what matched is computed by matching
//! again when a property is read.

use alloc::format;
use alloc::vec::Vec;

use super::{Native, accessor, native_data, native_named, to_string_id};
use crate::PropertyFlags;
use crate::heap::HeapError;
use crate::heap::object::{InternalTag, ObjectKind};
use crate::runtime::Intrinsic;
use crate::value::{ObjectId, StringId, Value};
use crate::vm::native::CallSite;
use crate::vm::{Cx, Throw, error};

/// The record's slots. The pattern is `undefined` before the first match and
/// `null` after a match of an expression `%RegExp%` did not construct, which
/// makes the properties throw.
const SOURCE: usize = 0;
const FLAGS: usize = 1;
const SUBJECT: usize = 2;
const START: usize = 3;
const INPUT: usize = 4;

/// The record and the accessors on the constructor.
pub(super) fn install(cx: &mut Cx<'_>, constructor: ObjectId) -> Result<(), HeapError> {
    let record = cx.heap.alloc_internal(
        ObjectKind::Builtin,
        InternalTag::RegExpLegacy,
        None,
        0,
        &[Value::UNDEFINED; 5],
        Default::default(),
        0,
    )?;
    cx.set_intrinsic(Intrinsic::RegExpLegacy, record);
    for (names, getter, setter) in [
        (
            ["input", "$_"],
            Native::RegExpLegacyInput,
            Some(Native::RegExpLegacySetInput),
        ),
        (["lastMatch", "$&"], Native::RegExpLegacyLastMatch, None),
        (["lastParen", "$+"], Native::RegExpLegacyLastParen, None),
        (["leftContext", "$`"], Native::RegExpLegacyLeftContext, None),
        (
            ["rightContext", "$'"],
            Native::RegExpLegacyRightContext,
            None,
        ),
    ] {
        for name in names {
            let key = cx.heap.property_key(name)?;
            accessor(cx, constructor, key, name, Some(getter), setter)?;
        }
    }
    for number in 1..=9 {
        let name = format!("${number}");
        let key = cx.heap.property_key(&name)?;
        let data = native_data(cx, &[Value::int32(number)]).map_err(|_| HeapError::OutOfMemory)?;
        let mark = cx.heap.roots().mark();
        cx.heap.roots().push(Value::object(data));
        let getter = native_named(
            cx,
            Native::RegExpLegacyParen,
            Some(&format!("get {name}")),
            Some(data),
        );
        let result = getter.and_then(|getter| {
            cx.heap.add_accessor(
                constructor,
                key,
                PropertyFlags::accessor(false, true),
                Value::object(getter),
                Value::UNDEFINED,
            )
        });
        cx.heap.roots().truncate(mark);
        result?;
    }
    Ok(())
}

/// Notes a successful match of `object` in `string` that starts at `start`.
pub(super) fn record(cx: &mut Cx<'_>, object: ObjectId, string: StringId, start: usize) {
    let legacy = cx.realm.intrinsic(Intrinsic::RegExpLegacy);
    let ordinary = Some(cx.realm.intrinsic(Intrinsic::RegExpPrototype));
    if cx.heap.prototype_of(object) != ordinary {
        for slot in [SOURCE, INPUT] {
            cx.heap.set_internal_slot(legacy, slot, Value::NULL);
        }
        return;
    }
    let program = cx.heap.regexps.get(cx.heap.header(object).payload);
    let (source, flags) = (program.source, program.flags);
    for (slot, value) in [
        (SOURCE, Value::string(source)),
        (FLAGS, Value::string(flags)),
        (SUBJECT, Value::string(string)),
        (START, Value::number(start as f64)),
        (INPUT, Value::string(string)),
    ] {
        cx.heap.set_internal_slot(legacy, slot, value);
    }
}

/// The record, for a receiver that is `%RegExp%`.
fn receiver(cx: &mut Cx<'_>, site: &CallSite) -> Result<ObjectId, Throw> {
    if site.this(cx) != Value::object(cx.realm.intrinsic(Intrinsic::RegExp)) {
        return Err(error::type_error(cx, "receiver is not RegExp"));
    }
    Ok(cx.realm.intrinsic(Intrinsic::RegExpLegacy))
}

fn invalidated(cx: &mut Cx<'_>) -> Throw {
    error::type_error(cx, "the last match is not available")
}

/// The last match again: the string and the captured ranges. `None` before
/// the first match.
#[allow(clippy::type_complexity)]
fn last_match(
    cx: &mut Cx<'_>,
    site: &CallSite,
) -> Result<Option<(StringId, Vec<Option<core::ops::Range<usize>>>)>, Throw> {
    let legacy = receiver(cx, site)?;
    let source = cx.heap.internal_slot(legacy, SOURCE);
    if source.is_null() {
        return Err(invalidated(cx));
    }
    let Some(source) = source.as_string() else {
        return Ok(None);
    };
    let flags = cx.heap.internal_slot(legacy, FLAGS).as_string().unwrap();
    let string = cx.heap.internal_slot(legacy, SUBJECT).as_string().unwrap();
    let start = cx.heap.internal_slot(legacy, START).as_f64().unwrap_or(0.0);
    cx.heap.roots().push(Value::string(string));
    let again = crate::vm::regexp::regexp_object(cx, source, flags)?;
    cx.heap.roots().push(again);
    let program = cx.heap.header(again.as_object().unwrap()).payload;
    let found = super::regexp::run(cx, program, string, start as usize)?;
    Ok(found.map(|found| (string, found.captures().to_vec())))
}

/// The text of a part of the last match, empty when there is none.
fn part(
    cx: &mut Cx<'_>,
    site: &CallSite,
    range: impl FnOnce(&[Option<core::ops::Range<usize>>], usize) -> Option<(usize, usize)>,
) -> Result<Value, Throw> {
    let found = last_match(cx, site)?;
    let found = found.and_then(|(string, captures)| {
        let length = cx.heap.string_len(string) as usize;
        range(&captures, length).map(|(start, end)| (string, start, end))
    });
    match found {
        Some((string, start, end)) => super::string::substring_value(cx, string, start, end),
        None => Ok(Value::string(cx.realm.names.empty)),
    }
}

fn capture(captures: &[Option<core::ops::Range<usize>>], index: usize) -> Option<(usize, usize)> {
    let range = captures.get(index)?.as_ref()?;
    Some((range.start, range.end))
}

pub(super) fn last_match_text(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    part(cx, &site, |captures, _| capture(captures, 0))
}

pub(super) fn last_paren(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    part(cx, &site, |captures, _| {
        let last = captures.len().checked_sub(1).filter(|&last| last > 0)?;
        capture(captures, last)
    })
}

pub(super) fn left_context(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    part(cx, &site, |captures, _| {
        capture(captures, 0).map(|(start, _)| (0, start))
    })
}

pub(super) fn right_context(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    part(cx, &site, |captures, length| {
        capture(captures, 0).map(|(_, end)| (end, length))
    })
}

pub(super) fn paren(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let number = site.data(cx, 0).as_int32().unwrap_or(0) as usize;
    part(cx, &site, |captures, _| capture(captures, number))
}

pub(super) fn input(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let legacy = receiver(cx, &site)?;
    let input = cx.heap.internal_slot(legacy, INPUT);
    if input.is_null() {
        return Err(invalidated(cx));
    }
    Ok(if input.is_undefined() {
        Value::string(cx.realm.names.empty)
    } else {
        input
    })
}

pub(super) fn set_input(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let legacy = receiver(cx, &site)?;
    let value = site.arg(cx, 0);
    let string = to_string_id(cx, value)?;
    cx.heap
        .set_internal_slot(legacy, INPUT, Value::string(string));
    Ok(Value::UNDEFINED)
}
