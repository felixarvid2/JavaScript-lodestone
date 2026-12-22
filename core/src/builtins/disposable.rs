//! `DisposableStack` and `AsyncDisposableStack` over `vm::dispose`, and the
//! `@@dispose` and `@@asyncDispose` methods of the iterator prototypes.

use super::{
    Native, accessor, install_constructor, link_constructor, methods, native_closure, native_data,
    native_function, symbol_method, to_string_tag,
};
use crate::heap::HeapError;
use crate::heap::object::{InternalTag, ObjectKind};
use crate::runtime::{Intrinsic, Names, WellKnown};
use crate::shape::PropertyFlags;
use crate::value::{ObjectId, Value};
use crate::vm::native::CallSite;
use crate::vm::object as internal;
use crate::vm::{Cx, Throw, dispose as disposal, error, jobs, ops};

/// The two stacks: tag, prototype and `toStringTag`.
#[derive(Clone, Copy)]
struct Stack {
    tag: InternalTag,
    prototype: Intrinsic,
    name: &'static str,
}

const SYNC: Stack = Stack {
    tag: InternalTag::DisposableStack,
    prototype: Intrinsic::DisposableStackPrototype,
    name: "DisposableStack",
};

const ASYNC: Stack = Stack {
    tag: InternalTag::AsyncDisposableStack,
    prototype: Intrinsic::AsyncDisposableStackPrototype,
    name: "AsyncDisposableStack",
};

pub(super) fn install(cx: &mut Cx<'_>) -> Result<(), HeapError> {
    install_stack(
        cx,
        SYNC,
        Native::DisposableStackConstructor,
        &[
            Native::DisposableStackAdopt,
            Native::DisposableStackDefer,
            Native::DisposableStackMove,
            Native::DisposableStackUse,
        ],
        Native::DisposableStackDisposed,
        Native::DisposableStackDispose,
    )?;
    install_stack(
        cx,
        ASYNC,
        Native::AsyncDisposableStackConstructor,
        &[
            Native::AsyncDisposableStackAdopt,
            Native::AsyncDisposableStackDefer,
            Native::AsyncDisposableStackMove,
            Native::AsyncDisposableStackUse,
        ],
        Native::AsyncDisposableStackDisposed,
        Native::AsyncDisposableStackDisposeAsync,
    )?;
    let flags = PropertyFlags::data(true, false, true);
    let iterator_prototype = cx.realm.intrinsic(Intrinsic::IteratorPrototype);
    let dispose = cx.realm.symbols.dispose;
    symbol_method(
        cx,
        iterator_prototype,
        dispose,
        Native::IteratorDispose,
        flags,
    )?;
    let async_iterator_prototype = cx.realm.intrinsic(Intrinsic::AsyncIteratorPrototype);
    let async_dispose = cx.realm.symbols.async_dispose;
    symbol_method(
        cx,
        async_iterator_prototype,
        async_dispose,
        Native::AsyncIteratorDispose,
        flags,
    )
}

fn install_stack(
    cx: &mut Cx<'_>,
    stack: Stack,
    constructor: Native,
    list: &[Native],
    disposed: Native,
    dispose: Native,
) -> Result<(), HeapError> {
    let object_prototype = cx.realm.intrinsic(Intrinsic::ObjectPrototype);
    let prototype = super::plain_object(cx, Some(object_prototype), 10)?;
    cx.set_intrinsic(stack.prototype, prototype);
    let constructor = install_constructor(cx, constructor)?;
    methods(cx, prototype, list)?;
    let key = cx.heap.static_property_key("disposed")?;
    accessor(cx, prototype, key, "disposed", Some(disposed), None)?;
    // `dispose` and `@@dispose` are one function.
    let is_async = stack.tag == ASYNC.tag;
    let function = Value::object(native_function(cx, dispose)?);
    let hidden = PropertyFlags::data(true, false, true);
    let name = if is_async { "disposeAsync" } else { "dispose" };
    super::define(cx, prototype, name, function, hidden)?;
    let symbol = if is_async {
        cx.realm.symbols.async_dispose
    } else {
        cx.realm.symbols.dispose
    };
    super::define_key(cx, prototype, WellKnown::key(symbol), function, hidden)?;
    to_string_tag(cx, prototype, stack.name)?;
    link_constructor(cx, constructor, prototype)
}

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

/// A new stack of `record`, which the caller roots.
fn new_stack(
    cx: &mut Cx<'_>,
    stack: Stack,
    prototype: ObjectId,
    record: ObjectId,
) -> Result<Value, Throw> {
    cx.heap
        .alloc_internal(
            ObjectKind::Builtin,
            stack.tag,
            Some(prototype),
            0,
            &[Value::object(record)],
            Default::default(),
            0,
        )
        .map(Value::object)
        .map_err(|failure| error::heap_error(cx, failure))
}

fn construct(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    if !site.construct {
        return Err(error::type_error(cx, "constructor requires 'new'"));
    }
    let prototype = internal::prototype_from_constructor(cx, site.new_target, stack.prototype)?;
    root(cx, Value::object(prototype));
    let record = disposal::new_record(cx)?;
    root(cx, Value::object(record));
    new_stack(cx, stack, prototype, record)
}

/// The receiver as a stack of `stack`'s kind, or `None`.
fn receiver(cx: &Cx<'_>, site: &CallSite, stack: Stack) -> Option<ObjectId> {
    site.this(cx).as_object().filter(|&object| {
        cx.heap.object_kind(object) == ObjectKind::Builtin
            && cx.heap.internal_tag(object) == stack.tag
    })
}

fn this_stack(cx: &mut Cx<'_>, site: &CallSite, stack: Stack) -> Result<ObjectId, Throw> {
    match receiver(cx, site, stack) {
        Some(object) => Ok(object),
        None => Err(error::type_error(cx, "incompatible receiver")),
    }
}

/// The receiver and its record, which must not be disposed.
fn pending(cx: &mut Cx<'_>, site: &CallSite, stack: Stack) -> Result<(ObjectId, ObjectId), Throw> {
    let this = this_stack(cx, site, stack)?;
    match cx.heap.internal_slot(this, 0).as_object() {
        Some(record) => Ok((this, record)),
        None => Err(error::reference_error(cx, "stack is already disposed")),
    }
}

fn add_value(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    let (_, record) = pending(cx, &site, stack)?;
    let value = site.arg(cx, 0);
    // The method's getter may dispose the stack and drop its record.
    root(cx, Value::object(record));
    disposal::add(cx, record, value, stack.tag == ASYNC.tag)?;
    Ok(value)
}

fn callable(cx: &mut Cx<'_>, value: Value) -> Result<Value, Throw> {
    if ops::is_callable(cx.heap, value) {
        Ok(value)
    } else {
        Err(error::type_error(cx, "not a function"))
    }
}

fn add_adopted(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    let (_, record) = pending(cx, &site, stack)?;
    let value = site.arg(cx, 0);
    let method = site.arg(cx, 1);
    let method = callable(cx, method)?;
    let kind = if stack.tag == ASYNC.tag {
        disposal::ASYNC
    } else {
        disposal::SYNC
    };
    disposal::push(cx, record, value, method, kind | disposal::ADOPTED)?;
    Ok(value)
}

fn add_deferred(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    let (_, record) = pending(cx, &site, stack)?;
    let method = site.arg(cx, 0);
    let method = callable(cx, method)?;
    let kind = if stack.tag == ASYNC.tag {
        disposal::ASYNC
    } else {
        disposal::SYNC
    };
    disposal::push(cx, record, Value::UNDEFINED, method, kind)?;
    Ok(Value::UNDEFINED)
}

/// `move()`: the resources go to a new stack of the intrinsic prototype.
fn transfer(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    let (this, record) = pending(cx, &site, stack)?;
    let prototype = cx.realm.intrinsic(stack.prototype);
    let moved = new_stack(cx, stack, prototype, record)?;
    cx.heap.set_internal_slot(this, 0, Value::UNDEFINED);
    Ok(moved)
}

fn is_disposed(cx: &mut Cx<'_>, site: CallSite, stack: Stack) -> Result<Value, Throw> {
    let this = this_stack(cx, &site, stack)?;
    Ok(Value::bool(cx.heap.internal_slot(this, 0).is_undefined()))
}

macro_rules! per_stack {
    ($($sync:ident, $async:ident => $function:ident;)*) => {
        $(
            pub(super) fn $sync(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
                $function(cx, site, SYNC)
            }

            pub(super) fn $async(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
                $function(cx, site, ASYNC)
            }
        )*
    };
}

per_stack! {
    constructor, async_constructor => construct;
    use_, async_use => add_value;
    adopt, async_adopt => add_adopted;
    defer, async_defer => add_deferred;
    move_, async_move => transfer;
    disposed, async_disposed => is_disposed;
}

/// `DisposableStack.prototype.dispose`.
pub(super) fn dispose(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = this_stack(cx, &site, SYNC)?;
    let Some(record) = cx.heap.internal_slot(this, 0).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    root(cx, Value::object(record));
    cx.heap.set_internal_slot(this, 0, Value::UNDEFINED);
    disposal::dispose_sync(cx, record)?;
    Ok(Value::UNDEFINED)
}

/// The slots of `disposeAsync`'s continuation.
const RECORD: usize = 0;
const RESOLVE: usize = 1;
const REJECT: usize = 2;
const ON_FULFILLED: usize = 3;
const ON_REJECTED: usize = 4;

/// `AsyncDisposableStack.prototype.disposeAsync`: every failure rejects the
/// promise it returns.
pub(super) fn dispose_async(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let [promise, resolve, reject] = jobs::new_capability(cx, constructor)?;
    let Some(this) = receiver(cx, &site, ASYNC) else {
        let thrown = error::type_error(cx, "incompatible receiver");
        root(cx, thrown.0);
        crate::vm::call(cx, reject, Value::UNDEFINED, &[thrown.0])?;
        return Ok(promise);
    };
    let Some(record) = cx.heap.internal_slot(this, 0).as_object() else {
        crate::vm::call(cx, resolve, Value::UNDEFINED, &[Value::UNDEFINED])?;
        return Ok(promise);
    };
    let data = native_data(
        cx,
        &[
            Value::object(record),
            resolve,
            reject,
            Value::UNDEFINED,
            Value::UNDEFINED,
        ],
    )?;
    cx.heap.set_internal_slot(this, 0, Value::UNDEFINED);
    root(cx, Value::object(data));
    let fulfilled = native_closure(cx, Native::AsyncDisposeFulfilled, data)?;
    cx.heap
        .set_internal_slot(data, ON_FULFILLED, Value::object(fulfilled));
    let rejected = native_closure(cx, Native::AsyncDisposeRejected, data)?;
    cx.heap
        .set_internal_slot(data, ON_REJECTED, Value::object(rejected));
    drive(cx, data)?;
    Ok(promise)
}

/// Disposes until a value is awaited or the promise settles.
fn drive(cx: &mut Cx<'_>, data: ObjectId) -> Result<(), Throw> {
    let slots = &cx.heap.internal(data).slots;
    let record = slots[RECORD].as_object().expect("a disposal record");
    let (fulfilled, rejected) = (slots[ON_FULFILLED], slots[ON_REJECTED]);
    loop {
        let (function, argument) = match disposal::step(cx, record) {
            Ok(Some(value)) => match jobs::await_then(cx, value, fulfilled, rejected) {
                Ok(()) => return Ok(()),
                Err(Throw(thrown)) if error::catchable(cx) => {
                    disposal::record_error(cx, record, thrown)?;
                    continue;
                }
                Err(throw) => return Err(throw),
            },
            Ok(None) => (RESOLVE, Value::UNDEFINED),
            Err(Throw(thrown)) if error::catchable(cx) => (REJECT, thrown),
            Err(throw) => return Err(throw),
        };
        root(cx, argument);
        let function = cx.heap.internal_slot(data, function);
        crate::vm::call(cx, function, Value::UNDEFINED, &[argument])?;
        return Ok(());
    }
}

/// The data object of a continuation.
fn data_of(cx: &Cx<'_>, site: &CallSite) -> ObjectId {
    let function = site.function.as_object().expect("a native closure");
    cx.heap
        .function_scope(function)
        .expect("a native closure's data")
        .object()
}

pub(super) fn on_fulfilled(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let data = data_of(cx, &site);
    drive(cx, data)?;
    Ok(Value::UNDEFINED)
}

pub(super) fn on_rejected(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let data = data_of(cx, &site);
    let record = cx.heap.internal_slot(data, RECORD);
    let reason = site.arg(cx, 0);
    disposal::record_error(cx, record.as_object().expect("a disposal record"), reason)?;
    drive(cx, data)?;
    Ok(Value::UNDEFINED)
}

/// `%Iterator.prototype%[@@dispose]`: calls `return`.
pub(super) fn iterator_dispose(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = site.this(cx);
    let key = Names::key(cx.realm.names.return_);
    if let Some(method) = internal::get_method(cx, this, key)? {
        root(cx, method);
        crate::vm::call(cx, method, this, &[])?;
    }
    Ok(Value::UNDEFINED)
}

/// `%AsyncIteratorPrototype%[@@asyncDispose]`: calls `return` and resolves
/// with `undefined` once its result has settled.
pub(super) fn async_iterator_dispose(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let capability = jobs::new_capability(cx, constructor)?;
    let [promise, resolve, reject] = capability;
    let this = site.this(cx);
    let outcome = (|| {
        let key = Names::key(cx.realm.names.return_);
        let Some(method) = internal::get_method(cx, this, key)? else {
            crate::vm::call(cx, resolve, Value::UNDEFINED, &[Value::UNDEFINED])?;
            return Ok(());
        };
        root(cx, method);
        let result = crate::vm::call(cx, method, this, &[])?;
        root(cx, result);
        let wrapper = jobs::promise_resolve(cx, constructor, result)?;
        root(cx, wrapper);
        let data = native_data(cx, &[])?;
        root(cx, Value::object(data));
        let done = native_closure(cx, Native::AsyncIteratorDisposed, data)?;
        jobs::perform_then(
            cx,
            wrapper.as_object().expect("a promise"),
            Value::object(done),
            Value::UNDEFINED,
            Some(capability),
            Value::UNDEFINED,
        )
    })();
    if let Err(Throw(thrown)) = outcome {
        if !error::catchable(cx) {
            return Err(Throw(thrown));
        }
        root(cx, thrown);
        crate::vm::call(cx, reject, Value::UNDEFINED, &[thrown])?;
    }
    Ok(promise)
}

/// The fulfilment handler of `@@asyncDispose`: `undefined`.
pub(super) fn async_iterator_disposed(_: &mut Cx<'_>, _: CallSite) -> Result<Value, Throw> {
    Ok(Value::UNDEFINED)
}
