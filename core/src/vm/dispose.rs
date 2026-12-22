//! Explicit resource management's `DisposeCapability`: the resources a
//! `DisposableStack` or a `using` scope holds and `DisposeResources`, which
//! the builtins drive natively and the loop drives from bytecode.
//!
//! A record is a native data object: a flags word, the completion's error,
//! then three slots per resource (value, method, kind). [`step`] disposes
//! from the last resource down until it has a value to await, so the same
//! steps serve synchronous and asynchronous disposal.

use super::error;
use super::jobs;
use super::object;
use super::{Cx, Frame, Throw};
use crate::bytecode::Insn;
use crate::runtime::{Intrinsic, WellKnown};
use crate::value::{ObjectId, Value};

/// A `sync-dispose` resource.
pub(crate) const SYNC: i32 = 0;
/// An `async-dispose` resource whose method's result is awaited.
pub(crate) const ASYNC: i32 = 1;
/// An `async-dispose` resource disposed by its `@@dispose` method: the
/// result is not awaited, only the promise around the call.
pub(crate) const FALLBACK: i32 = 2;
/// The method takes the value as its argument (`adopt`).
pub(crate) const ADOPTED: i32 = 4;

const FLAGS: usize = 0;
const ERROR: usize = 1;
const RESOURCES: usize = 2;
const RESOURCE: usize = 3;

const NEEDS_AWAIT: i32 = 1;
const HAS_AWAITED: i32 = 2;
const HAS_ERROR: i32 = 4;

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

fn flags(cx: &Cx<'_>, record: ObjectId) -> i32 {
    cx.heap.internal_slot(record, FLAGS).as_int32().unwrap_or(0)
}

fn set_flags(cx: &mut Cx<'_>, record: ObjectId, flags: i32) {
    cx.heap
        .set_internal_slot(record, FLAGS, Value::int32(flags));
}

/// An empty record; the caller roots it.
pub(crate) fn new_record(cx: &mut Cx<'_>) -> Result<ObjectId, Throw> {
    crate::builtins::native_data(cx, &[Value::int32(0), Value::UNDEFINED])
}

/// `AddDisposableResource(value, hint)`: finds `value`'s dispose method.
/// The caller roots `record` and `value`.
pub(crate) fn add(
    cx: &mut Cx<'_>,
    record: ObjectId,
    value: Value,
    is_async: bool,
) -> Result<(), Throw> {
    if value.is_undefined() || value.is_null() {
        // An `await using` of nothing still awaits once.
        return if is_async {
            push(cx, record, Value::UNDEFINED, Value::UNDEFINED, ASYNC)
        } else {
            Ok(())
        };
    }
    if value.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    let mut kind = SYNC;
    let mut method = None;
    if is_async {
        let key = WellKnown::key(cx.realm.symbols.async_dispose);
        method = object::get_method(cx, value, key)?;
        kind = if method.is_some() { ASYNC } else { FALLBACK };
    }
    if method.is_none() {
        let key = WellKnown::key(cx.realm.symbols.dispose);
        method = object::get_method(cx, value, key)?;
    }
    let Some(method) = method else {
        return Err(error::type_error(cx, "value is not disposable"));
    };
    push(cx, record, value, method, kind)
}

/// Adds a resource whose method is already known.
pub(crate) fn push(
    cx: &mut Cx<'_>,
    record: ObjectId,
    value: Value,
    method: Value,
    kind: i32,
) -> Result<(), Throw> {
    let mark = cx.heap.roots().mark();
    root(cx, value);
    root(cx, method);
    let result = cx
        .heap
        .extend_internal_slots(record, &[value, method, Value::int32(kind)]);
    cx.heap.roots().truncate(mark);
    result.map_err(|failure| error::heap_error(cx, failure))
}

/// Merges a throw into the record's completion: a second error suppresses
/// the first.
pub(crate) fn record_error(cx: &mut Cx<'_>, record: ObjectId, thrown: Value) -> Result<(), Throw> {
    let mark = cx.heap.roots().mark();
    root(cx, thrown);
    let state = flags(cx, record);
    let value = if state & HAS_ERROR != 0 {
        let suppressed = cx.heap.internal_slot(record, ERROR);
        root(cx, suppressed);
        error::new_suppressed(cx, thrown, suppressed)
    } else {
        Ok(thrown)
    };
    cx.heap.roots().truncate(mark);
    cx.heap.set_internal_slot(record, ERROR, value?);
    set_flags(cx, record, state | HAS_ERROR);
    Ok(())
}

/// `DisposeResources` up to its next `Await`: `Some` is the value to await
/// (a rejection goes to [`record_error`] before the next step), `None` the
/// end of a normal completion. A throw completion is returned as a throw.
pub(crate) fn step(cx: &mut Cx<'_>, record: ObjectId) -> Result<Option<Value>, Throw> {
    loop {
        let state = flags(cx, record);
        let length = cx.heap.internal(record).slots.len();
        if length == RESOURCES {
            if state & (NEEDS_AWAIT | HAS_AWAITED) == NEEDS_AWAIT {
                set_flags(cx, record, (state & !NEEDS_AWAIT) | HAS_AWAITED);
                return Ok(Some(Value::UNDEFINED));
            }
            if state & HAS_ERROR == 0 {
                return Ok(None);
            }
            let thrown = cx.heap.internal_slot(record, ERROR);
            cx.heap.set_internal_slot(record, ERROR, Value::UNDEFINED);
            set_flags(cx, record, state & !HAS_ERROR);
            return Err(Throw(thrown));
        }
        let base = length - RESOURCE;
        let slots = &cx.heap.internal(record).slots;
        let (value, method) = (slots[base], slots[base + 1]);
        let kind = slots[base + 2].as_int32().unwrap_or(SYNC);
        // A synchronous disposer after a skipped asynchronous one waits
        // first.
        if kind & !ADOPTED == SYNC && state & (NEEDS_AWAIT | HAS_AWAITED) == NEEDS_AWAIT {
            set_flags(cx, record, state & !NEEDS_AWAIT);
            return Ok(Some(Value::UNDEFINED));
        }
        let mark = cx.heap.roots().mark();
        root(cx, value);
        root(cx, method);
        cx.heap.internal_mut(record).slots.truncate(base);
        if method.is_undefined() {
            set_flags(cx, record, state | NEEDS_AWAIT);
            cx.heap.roots().truncate(mark);
            continue;
        }
        let outcome = dispose(cx, value, method, kind);
        cx.heap.roots().truncate(mark);
        match outcome {
            Ok(_) if kind & !ADOPTED == SYNC => {}
            Ok(result) => {
                let state = flags(cx, record);
                set_flags(cx, record, state | HAS_AWAITED);
                return Ok(Some(result));
            }
            Err(Throw(thrown)) if error::catchable(cx) => record_error(cx, record, thrown)?,
            Err(throw) => return Err(throw),
        }
    }
}

/// `Dispose`'s call: the method's result, or for a synchronous method of an
/// asynchronous resource the promise `GetDisposeMethod` wraps it in.
fn dispose(cx: &mut Cx<'_>, value: Value, method: Value, kind: i32) -> Result<Value, Throw> {
    let argument = [value];
    let (this, args): (Value, &[Value]) = if kind & ADOPTED != 0 {
        (Value::UNDEFINED, &argument)
    } else {
        (value, &[])
    };
    if kind & !ADOPTED != FALLBACK {
        return super::call(cx, method, this, args);
    }
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let [promise, resolve, reject] = jobs::new_capability(cx, constructor)?;
    match super::call(cx, method, this, args) {
        Ok(_) => super::call(cx, resolve, Value::UNDEFINED, &[Value::UNDEFINED])?,
        Err(Throw(thrown)) if error::catchable(cx) => {
            root(cx, thrown);
            super::call(cx, reject, Value::UNDEFINED, &[thrown])?
        }
        Err(throw) => return Err(throw),
    };
    Ok(promise)
}

/// [`Opcode::Dispose`]: the loop's forms over registers.
#[cold]
#[inline(never)]
pub(super) fn dispose_op(cx: &mut Cx<'_>, frame: &Frame, insn: Insn) -> Result<(), Throw> {
    use crate::bytecode::opcode::dispose as form;
    let base = frame.base as usize;
    let (a, b) = (base + insn.a as usize, base + insn.b as usize);
    let (first, second) = (cx.heap.vm.registers[a], cx.heap.vm.registers[b]);
    let record = |value: Value| value.as_object().expect("a disposal record");
    match insn.imm {
        form::SCOPE => {
            let record = new_record(cx)?;
            cx.heap.vm.registers[a] = Value::object(record);
        }
        form::USE | form::USE_ASYNC => {
            add(cx, record(first), second, insn.imm == form::USE_ASYNC)?;
        }
        form::NEXT => {
            let next = step(cx, record(first))?;
            cx.heap.vm.registers[a] = next.unwrap_or(Value::UNDEFINED);
            cx.heap.vm.registers[b] = Value::bool(next.is_some());
        }
        _ => record_error(cx, record(second), first)?,
    }
    Ok(())
}

/// `DisposeResources` of a record that holds only synchronous resources.
pub(crate) fn dispose_sync(cx: &mut Cx<'_>, record: ObjectId) -> Result<(), Throw> {
    while step(cx, record)?.is_some() {
        debug_assert!(false, "a synchronous record awaits nothing");
    }
    Ok(())
}
