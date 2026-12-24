//! `Symbol.species`: `SpeciesConstructor` (7.3.22) and the lookup of
//! `ArraySpeciesCreate` (10.4.2.3).
//!
//! The lookups run JavaScript only when something on the way was changed, so
//! each first asks [`is_pristine`]: a few own-property reads that decide
//! whether the lookups can only find the intrinsic, unobservably.

use super::Native;
use crate::heap::object::ObjectKind;
use crate::runtime::{Intrinsic, Names, WellKnown};
use crate::value::{ObjectId, Value};
use crate::vm::object::{self as internal};
use crate::vm::{Cx, Throw, error, number, property};

/// Whether reading `object.constructor[@@species]` is unobservable and gives
/// `constructor`: `object.constructor` is a data property that holds it, and
/// the `@@species` found on it is an intrinsic getter, which answers with its
/// receiver. `object` must be rooted.
fn is_pristine(cx: &mut Cx<'_>, object: ObjectId, constructor: Intrinsic) -> bool {
    let constructor = cx.realm.intrinsic(constructor);
    let key = Names::key(cx.realm.names.constructor);
    if property::known_data(cx, object, key) != Some(Value::object(constructor)) {
        return false;
    }
    let species = WellKnown::key(cx.realm.symbols.species);
    property::known_getter(cx, constructor, species)
        .and_then(Value::as_object)
        .is_some_and(|getter| {
            cx.heap.object_kind(getter) == ObjectKind::Function
                && cx.heap.function_record(getter).native == Native::SpeciesGetter.index()
        })
}

/// `SpeciesConstructor(O, defaultConstructor)`, rooted. An `object` that
/// [`is_pristine`] for the default skips the two property reads.
pub(super) fn constructor(
    cx: &mut Cx<'_>,
    object: ObjectId,
    default: Intrinsic,
) -> Result<Value, Throw> {
    let intrinsic = Value::object(cx.realm.intrinsic(default));
    if is_pristine(cx, object, default) {
        return Ok(intrinsic);
    }
    let key = Names::key(cx.realm.names.constructor);
    let constructor = property::get_known(cx, Value::object(object), key)?;
    if constructor.is_undefined() {
        return Ok(intrinsic);
    }
    let Some(constructor) = constructor.as_object() else {
        return Err(error::type_error(cx, "not an object"));
    };
    cx.heap.roots().push(Value::object(constructor));
    let key = WellKnown::key(cx.realm.symbols.species);
    let species = property::get_known(cx, Value::object(constructor), key)?;
    if species.is_undefined() || species.is_null() {
        return Ok(intrinsic);
    }
    if !internal::is_constructor(cx, species) {
        return Err(error::not_a_constructor(cx, species));
    }
    cx.heap.roots().push(species);
    Ok(species)
}

/// `ArraySpeciesCreate(originalArray, length)` up to the point where it
/// would be `ArrayCreate(length)`: `None` then, and the caller creates the
/// array itself (with its own storage shortcuts); else the object the
/// species constructor made, rooted.
pub(super) fn array_create(
    cx: &mut Cx<'_>,
    original: ObjectId,
    length: u64,
) -> Result<Option<ObjectId>, Throw> {
    let array = Intrinsic::Array;
    if cx.heap.object_kind(original) == ObjectKind::Array && is_pristine(cx, original, array) {
        return Ok(None);
    }
    if !internal::is_array(cx, Value::object(original))? {
        return Ok(None);
    }
    let key = Names::key(cx.realm.names.constructor);
    let mut constructor = property::get_known(cx, Value::object(original), key)?;
    // Step 4: another realm's `%Array%` counts as none.
    if let Some(object) = constructor.as_object()
        && internal::is_constructor(cx, constructor)
    {
        let realm = internal::function_realm(cx, object)?;
        if realm != cx.heap.realm && object == cx.intrinsic_of(realm, array) {
            constructor = Value::UNDEFINED;
        }
    }
    if let Some(object) = constructor.as_object() {
        cx.heap.roots().push(constructor);
        let key = WellKnown::key(cx.realm.symbols.species);
        constructor = property::get_known(cx, Value::object(object), key)?;
        if constructor.is_null() {
            constructor = Value::UNDEFINED;
        }
    }
    // Constructing `%Array%` with a length is `ArrayCreate(length)`.
    if constructor.is_undefined() || constructor == Value::object(cx.realm.intrinsic(array)) {
        return Ok(None);
    }
    if !internal::is_constructor(cx, constructor) {
        return Err(error::construct_error(cx, constructor));
    }
    cx.heap.roots().push(constructor);
    let length = [number::number(length as f64)];
    let result = crate::vm::construct(cx, constructor, &length, constructor)?;
    cx.heap.roots().push(result);
    Ok(Some(result.as_object().expect("a constructed object")))
}
