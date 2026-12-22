//! `Array.fromAsync`: the specification's async closure as a state machine.
//! One native data object holds what the closure's variables would; each
//! `Await` resumes it through two native closures over that object.

use super::array::{MAX_LENGTH, create_at, index_value, length_of, set_length};
use super::{Native, native_closure, native_data};
use crate::runtime::{Intrinsic, Names, WellKnown};
use crate::value::{ObjectId, Value};
use crate::vm::native::CallSite;
use crate::vm::object::{self as internal};
use crate::vm::{Cx, Throw, error, iter, jobs, ops};

/// The record's slots.
const RESOLVE: usize = 0;
const REJECT: usize = 1;
/// The array being filled.
const TARGET: usize = 2;
/// The next index.
const INDEX: usize = 3;
const MAPPER: usize = 4;
const THIS_ARG: usize = 5;
/// The async iterator, or the array-like object.
const SOURCE: usize = 6;
/// The iterator's `next`; `undefined` for an array-like.
const NEXT: usize = 7;
/// The array-like's length.
const LENGTH: usize = 8;
/// What is being awaited.
const STATE: usize = 9;
/// The throw completion an iterator close keeps.
const ERROR: usize = 10;
const ON_FULFILLED: usize = 11;
const ON_REJECTED: usize = 12;
const SLOTS: usize = 13;

/// `Await(next())`.
const AWAIT_NEXT: i32 = 0;
/// `Await(arrayLike[k])`.
const AWAIT_ELEMENT: i32 = 1;
/// `Await(mapfn(value, k))`.
const AWAIT_MAPPED: i32 = 2;
/// `AsyncIteratorClose`'s `Await(return())`.
const AWAIT_CLOSE: i32 = 3;

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

fn get(cx: &Cx<'_>, record: ObjectId, slot: usize) -> Value {
    cx.heap.internal_slot(record, slot)
}

fn set(cx: &mut Cx<'_>, record: ObjectId, slot: usize, value: Value) {
    cx.heap.set_internal_slot(record, slot, value);
}

fn index(cx: &Cx<'_>, record: ObjectId, slot: usize) -> u64 {
    get(cx, record, slot).as_f64().unwrap_or(0.0) as u64
}

/// `Array.fromAsync(asyncItems, mapfn, thisArg)`.
pub(super) fn from_async(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let [promise, resolve, reject] = jobs::new_capability(cx, constructor)?;
    let mut slots = [Value::UNDEFINED; SLOTS];
    slots[RESOLVE] = resolve;
    slots[REJECT] = reject;
    slots[INDEX] = Value::int32(0);
    slots[MAPPER] = site.arg(cx, 1);
    slots[THIS_ARG] = site.arg(cx, 2);
    let record = native_data(cx, &slots)?;
    root(cx, Value::object(record));
    let fulfilled = native_closure(cx, Native::ArrayFromAsyncFulfilled, record)?;
    set(cx, record, ON_FULFILLED, Value::object(fulfilled));
    let rejected = native_closure(cx, Native::ArrayFromAsyncRejected, record)?;
    set(cx, record, ON_REJECTED, Value::object(rejected));
    let outcome = start(cx, record, &site);
    finish(cx, record, outcome)?;
    Ok(promise)
}

/// An abrupt completion of the closure rejects the promise.
fn finish(cx: &mut Cx<'_>, record: ObjectId, outcome: Result<(), Throw>) -> Result<(), Throw> {
    let Err(Throw(reason)) = outcome else {
        return Ok(());
    };
    if !error::catchable(cx) {
        return Err(Throw(reason));
    }
    root(cx, reason);
    let reject = get(cx, record, REJECT);
    crate::vm::call(cx, reject, Value::UNDEFINED, &[reason])?;
    Ok(())
}

/// The closure up to its first `Await`.
fn start(cx: &mut Cx<'_>, record: ObjectId, site: &CallSite) -> Result<(), Throw> {
    let mapper = get(cx, record, MAPPER);
    if !mapper.is_undefined() && !ops::is_callable(cx.heap, mapper) {
        return Err(error::type_error(cx, "not a function"));
    }
    let items = site.arg(cx, 0);
    let constructor = site.this(cx);
    let key = WellKnown::key(cx.realm.symbols.async_iterator);
    let async_method = internal::get_method(cx, items, key)?;
    let sync_method = match async_method {
        Some(_) => None,
        None => {
            let key = WellKnown::key(cx.realm.symbols.iterator);
            internal::get_method(cx, items, key)?
        }
    };
    if let Some(method) = async_method.or(sync_method) {
        root(cx, method);
        let iter::Iter::Protocol {
            mut iterator,
            mut next,
        } = iter::from_method(cx, items, method)?
        else {
            unreachable!("from_method builds a protocol record");
        };
        if async_method.is_none() {
            iterator = crate::builtins::async_from_sync_iterator(cx, iterator, next)?;
            root(cx, iterator);
            next = crate::vm::property::get(cx, iterator, Names::key(cx.realm.names.next))?;
            root(cx, next);
        }
        set(cx, record, SOURCE, iterator);
        set(cx, record, NEXT, next);
        let target = if internal::is_constructor(cx, constructor) {
            let target = crate::vm::construct(cx, constructor, &[], constructor)?;
            target.as_object().expect("a constructed object")
        } else {
            internal::array_create(cx, 0)?
        };
        set(cx, record, TARGET, Value::object(target));
    } else {
        let source = internal::to_object(cx, items)?;
        set(cx, record, SOURCE, Value::object(source));
        let length = length_of(cx, source)?;
        set(cx, record, LENGTH, index_value(length));
        let target = if internal::is_constructor(cx, constructor) {
            let target =
                crate::vm::construct(cx, constructor, &[index_value(length)], constructor)?;
            target.as_object().expect("a constructed object")
        } else {
            internal::array_create(cx, length)?
        };
        set(cx, record, TARGET, Value::object(target));
    }
    advance(cx, record)
}

/// The head of either loop: reads the next item and awaits it, or resolves.
fn advance(cx: &mut Cx<'_>, record: ObjectId) -> Result<(), Throw> {
    let position = index(cx, record, INDEX);
    let next = get(cx, record, NEXT);
    let source = get(cx, record, SOURCE);
    if !next.is_undefined() {
        if position >= MAX_LENGTH {
            let error = error::type_error(cx, "array too long");
            return close(cx, record, error);
        }
        let result = crate::vm::call(cx, next, source, &[])?;
        return wait(cx, record, result, AWAIT_NEXT);
    }
    if position >= index(cx, record, LENGTH) {
        return complete(cx, record);
    }
    let source = source.as_object().expect("an array-like");
    let key = internal::number_key(cx, position as f64)?;
    let value = internal::get_property(cx, source, key)?;
    wait(cx, record, value, AWAIT_ELEMENT)
}

/// Sets `length` and resolves the promise with the array.
fn complete(cx: &mut Cx<'_>, record: ObjectId) -> Result<(), Throw> {
    let target = get(cx, record, TARGET);
    let length = index(cx, record, INDEX);
    set_length(cx, target.as_object().expect("the array"), length)?;
    let resolve = get(cx, record, RESOLVE);
    crate::vm::call(cx, resolve, Value::UNDEFINED, &[target])?;
    Ok(())
}

/// `Await(value)`: the closure continues in `state`.
fn wait(cx: &mut Cx<'_>, record: ObjectId, value: Value, state: i32) -> Result<(), Throw> {
    root(cx, value);
    set(cx, record, STATE, Value::int32(state));
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let promise = jobs::promise_resolve(cx, constructor, value)?;
    root(cx, promise);
    let (fulfilled, rejected) = (get(cx, record, ON_FULFILLED), get(cx, record, ON_REJECTED));
    jobs::perform_then(
        cx,
        promise.as_object().expect("a promise"),
        fulfilled,
        rejected,
        None,
        Value::UNDEFINED,
    )
}

/// An awaited value arrived.
fn fulfilled(cx: &mut Cx<'_>, record: ObjectId, value: Value) -> Result<(), Throw> {
    match get(cx, record, STATE).as_int32() {
        Some(AWAIT_NEXT) => {
            let Some(result) = value.as_object() else {
                return Err(error::type_error(cx, "iterator must return an object"));
            };
            let names = cx.realm.names;
            let done = internal::get_property(cx, result, Names::key(names.done))?;
            if ops::to_boolean(cx.heap, done) {
                return complete(cx, record);
            }
            let value = internal::get_property(cx, result, Names::key(names.value))?;
            map_or_store(cx, record, value)
        }
        Some(AWAIT_ELEMENT) => map_or_store(cx, record, value),
        Some(AWAIT_MAPPED) => store(cx, record, value),
        _ => Err(Throw(get(cx, record, ERROR))),
    }
}

fn map_or_store(cx: &mut Cx<'_>, record: ObjectId, value: Value) -> Result<(), Throw> {
    let mapper = get(cx, record, MAPPER);
    if mapper.is_undefined() {
        return store(cx, record, value);
    }
    let this_arg = get(cx, record, THIS_ARG);
    let position = get(cx, record, INDEX);
    root(cx, value);
    let outcome = crate::vm::call(cx, mapper, this_arg, &[value, position])
        .and_then(|mapped| wait(cx, record, mapped, AWAIT_MAPPED));
    match outcome {
        Err(throw) if !get(cx, record, NEXT).is_undefined() => close(cx, record, throw),
        outcome => outcome,
    }
}

/// `CreateDataPropertyOrThrow(A, Pk, value)`, then the next turn.
fn store(cx: &mut Cx<'_>, record: ObjectId, value: Value) -> Result<(), Throw> {
    let target = get(cx, record, TARGET).as_object().expect("the array");
    let position = index(cx, record, INDEX);
    root(cx, value);
    if let Err(throw) = create_at(cx, target, position, value) {
        if get(cx, record, NEXT).is_undefined() {
            return Err(throw);
        }
        return close(cx, record, throw);
    }
    set(cx, record, INDEX, index_value(position + 1));
    advance(cx, record)
}

/// `AsyncIteratorClose` with a throw completion, which wins over whatever
/// `return` does.
fn close(cx: &mut Cx<'_>, record: ObjectId, throw: Throw) -> Result<(), Throw> {
    if !error::catchable(cx) {
        return Err(throw);
    }
    root(cx, throw.0);
    set(cx, record, ERROR, throw.0);
    let iterator = get(cx, record, SOURCE);
    let key = Names::key(cx.realm.names.return_);
    let waited = match internal::get_method(cx, iterator, key) {
        Ok(Some(method)) => crate::vm::call(cx, method, iterator, &[])
            .and_then(|result| wait(cx, record, result, AWAIT_CLOSE)),
        Ok(None) => return Err(throw),
        Err(other) => Err(other),
    };
    match waited {
        Ok(()) => Ok(()),
        Err(_) if error::catchable(cx) => Err(throw),
        Err(other) => Err(other),
    }
}

/// The record of a continuation: its closure's data object.
fn record_of(cx: &Cx<'_>, site: &CallSite) -> ObjectId {
    let function = site.function.as_object().expect("a native closure");
    cx.heap
        .function_scope(function)
        .expect("a native closure's data")
        .object()
}

pub(super) fn on_fulfilled(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let record = record_of(cx, &site);
    let value = site.arg(cx, 0);
    let outcome = fulfilled(cx, record, value);
    finish(cx, record, outcome)?;
    Ok(Value::UNDEFINED)
}

pub(super) fn on_rejected(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let record = record_of(cx, &site);
    let reason = site.arg(cx, 0);
    let outcome = match get(cx, record, STATE).as_int32() {
        Some(AWAIT_MAPPED) if !get(cx, record, NEXT).is_undefined() => {
            close(cx, record, Throw(reason))
        }
        Some(AWAIT_CLOSE) => Err(Throw(get(cx, record, ERROR))),
        _ => Err(Throw(reason)),
    };
    finish(cx, record, outcome)?;
    Ok(Value::UNDEFINED)
}
