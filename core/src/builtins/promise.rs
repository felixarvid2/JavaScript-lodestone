//! `Promise`: the constructor, `then`, `catch`, `finally` and the static
//! combinators, over `vm::jobs`. `then` and `finally` construct through
//! `SpeciesConstructor`.

use crate::vm::wording;
use alloc::format;
use alloc::vec::Vec;

use super::{
    Native, accessor, install_constructor, link_constructor, methods, native_closure, native_data,
    species, to_string_tag,
};
use crate::heap::HeapError;
use crate::heap::object::ObjectKind;
use crate::runtime::{Intrinsic, Names, WellKnown};
use crate::shape::PropertyFlags;
use crate::value::{ObjectId, Value};
use crate::vm::jobs;
use crate::vm::native::CallSite;
use crate::vm::object as internal;
use crate::vm::{Cx, Throw, error, iter, ops};

pub(super) fn install(cx: &mut Cx<'_>) -> Result<(), HeapError> {
    let object_prototype = cx.realm.intrinsic(Intrinsic::ObjectPrototype);
    let prototype = super::plain_object(cx, Some(object_prototype), 8)?;
    cx.set_intrinsic(Intrinsic::PromisePrototype, prototype);
    let promise = install_constructor(cx, Native::PromiseConstructor)?;
    cx.set_intrinsic(Intrinsic::Promise, promise);
    methods(
        cx,
        promise,
        &[
            Native::PromiseResolveStatic,
            Native::PromiseRejectStatic,
            Native::PromiseAll,
            Native::PromiseAllSettled,
            Native::PromiseAllKeyed,
            Native::PromiseAllSettledKeyed,
            Native::PromiseAny,
            Native::PromiseTry,
            Native::PromiseRace,
            Native::PromiseWithResolvers,
        ],
    )?;
    let species = WellKnown::key(cx.realm.symbols.species);
    accessor(
        cx,
        promise,
        species,
        "[Symbol.species]",
        Some(Native::SpeciesGetter),
        None,
    )?;
    methods(
        cx,
        prototype,
        &[
            Native::PromiseThen,
            Native::PromiseCatch,
            Native::PromiseFinally,
        ],
    )?;
    to_string_tag(cx, prototype, "Promise")?;
    link_constructor(cx, promise, prototype)
}

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

/// `get [Symbol.species]`: `this`, on every constructor that has one.
pub(super) fn species_getter(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    Ok(site.this(cx))
}

/// `new Promise(executor)`.
pub(super) fn constructor(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    if !site.construct {
        return Err(error::type_error(cx, "must be called with new"));
    }
    let executor = site.arg(cx, 0);
    if !ops::is_callable(cx.heap, executor) {
        return Err(error::worded(cx, "not a function", |cx| {
            format!(
                "Promise resolver {} is not a function",
                wording::shown(cx, executor)
            )
        }));
    }
    let prototype =
        internal::prototype_from_constructor(cx, site.new_target, Intrinsic::PromisePrototype)?;
    let promise = jobs::new_promise(cx, prototype)?;
    root(cx, Value::object(promise));
    let (resolve, reject) = jobs::resolving_functions(cx, promise)?;
    if let Err(Throw(thrown)) = crate::vm::call(
        cx,
        executor,
        Value::UNDEFINED,
        &[Value::object(resolve), Value::object(reject)],
    ) {
        if !error::catchable(cx) {
            return Err(Throw(thrown));
        }
        root(cx, thrown);
        crate::vm::call(cx, Value::object(reject), Value::UNDEFINED, &[thrown])?;
    }
    Ok(Value::object(promise))
}

pub(super) fn resolve_function(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    jobs::resolve_function(cx, site)
}

pub(super) fn reject_function(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    jobs::reject_function(cx, site)
}

pub(super) fn capability_executor(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    jobs::capability_executor(cx, site)
}

fn this_promise(cx: &mut Cx<'_>, site: &CallSite) -> Result<ObjectId, Throw> {
    let this = site.this(cx);
    if jobs::is_promise(cx, this) {
        return Ok(this.as_object().unwrap());
    }
    Err(error::object_expected(cx, "Promise", this))
}

/// `SpeciesConstructor(promise, %Promise%)`, rooted.
fn species_constructor(cx: &mut Cx<'_>, promise: ObjectId) -> Result<Value, Throw> {
    species::constructor(cx, promise, Intrinsic::Promise)
}

/// `Promise.prototype.then(onFulfilled, onRejected)`.
pub(super) fn then(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let promise = this_promise(cx, &site)?;
    let (on_fulfilled, on_rejected) = (site.arg(cx, 0), site.arg(cx, 1));
    let constructor = species_constructor(cx, promise)?;
    let capability = jobs::then_capability(cx, constructor)?;
    jobs::perform_then(
        cx,
        promise,
        on_fulfilled,
        on_rejected,
        Some(capability),
        Value::UNDEFINED,
    )?;
    Ok(capability[0])
}

/// `Promise.prototype.catch(onRejected)`: `this.then(undefined, onRejected)`.
pub(super) fn catch(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = site.this(cx);
    let on_rejected = site.arg(cx, 0);
    let key = Names::key(cx.realm.names.then);
    internal::invoke(cx, this, key, &[Value::UNDEFINED, on_rejected])
}

/// `Promise.prototype.finally(onFinally)`.
pub(super) fn finally(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = site.this(cx);
    let Some(promise) = this.as_object() else {
        return Err(error::type_error(cx, "not an object"));
    };
    let constructor = species_constructor(cx, promise)?;
    let on_finally = site.arg(cx, 0);
    let (then_finally, catch_finally) = if ops::is_callable(cx.heap, on_finally) {
        let data = native_data(cx, &[on_finally, constructor])?;
        root(cx, Value::object(data));
        let then_finally = native_closure(cx, Native::PromiseThenFinally, data)?;
        root(cx, Value::object(then_finally));
        let catch_finally = native_closure(cx, Native::PromiseCatchFinally, data)?;
        root(cx, Value::object(catch_finally));
        (Value::object(then_finally), Value::object(catch_finally))
    } else {
        (on_finally, on_finally)
    };
    let key = Names::key(cx.realm.names.then);
    internal::invoke(cx, this, key, &[then_finally, catch_finally])
}

/// The `finally` handlers: call `onFinally`, then pass the value through (or
/// rethrow the reason) once its result settles.
fn finally_handler(cx: &mut Cx<'_>, site: CallSite, rejected: bool) -> Result<Value, Throw> {
    let on_finally = site.data(cx, 0);
    let constructor = site.data(cx, 1);
    let value = site.arg(cx, 0);
    let result = crate::vm::call(cx, on_finally, Value::UNDEFINED, &[])?;
    root(cx, result);
    let promise = jobs::promise_resolve(cx, constructor, result)?;
    root(cx, promise);
    let data = native_data(cx, &[value])?;
    let native = if rejected {
        Native::PromiseThrower
    } else {
        Native::PromiseValueThunk
    };
    let thunk = native_closure(cx, native, data)?;
    let key = Names::key(cx.realm.names.then);
    internal::invoke(cx, promise, key, &[Value::object(thunk)])
}

pub(super) fn then_finally(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    finally_handler(cx, site, false)
}

pub(super) fn catch_finally(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    finally_handler(cx, site, true)
}

pub(super) fn value_thunk(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    Ok(site.data(cx, 0))
}

pub(super) fn thrower(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    Err(Throw(site.data(cx, 0)))
}

/// `Promise.resolve(x)`.
pub(super) fn resolve_static(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    if constructor.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    let value = site.arg(cx, 0);
    jobs::promise_resolve(cx, constructor, value)
}

/// `Promise.reject(r)`.
pub(super) fn reject_static(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    let reason = site.arg(cx, 0);
    if let Some(promise) = jobs::own_promise(cx, constructor)? {
        jobs::reject_promise(cx, promise, reason);
        return Ok(Value::object(promise));
    }
    let [promise, _, reject] = jobs::new_capability(cx, constructor)?;
    crate::vm::call(cx, reject, Value::UNDEFINED, &[reason])?;
    Ok(promise)
}

/// `Promise.withResolvers()`.
pub(super) fn with_resolvers(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    let [promise, resolve, reject] = jobs::new_capability(cx, constructor)?;
    let object = super::new_plain(cx, 3)?;
    root(cx, Value::object(object));
    let names = cx.realm.names;
    for (name, value) in [
        (names.promise, promise),
        (names.resolve, resolve),
        (names.reject, reject),
    ] {
        cx.heap
            .add_property(object, Names::key(name), PropertyFlags::DEFAULT, value)
            .map_err(|error| error::heap_error(cx, error))?;
    }
    Ok(Value::object(object))
}

/// `Promise.try(f, ...args)`.
pub(super) fn try_(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    if constructor.as_object().is_none() {
        return Err(error::type_error(cx, "not an object"));
    }
    let function = site.arg(cx, 0);
    let args: Vec<Value> = (1..site.argc).map(|index| site.arg(cx, index)).collect();
    match crate::vm::call(cx, function, Value::UNDEFINED, &args) {
        // A promise of this constructor is not wrapped again.
        Ok(value) => {
            root(cx, value);
            jobs::promise_resolve(cx, constructor, value)
        }
        Err(Throw(reason)) if error::catchable(cx) => {
            root(cx, reason);
            let [promise, _, reject] = jobs::new_capability(cx, constructor)?;
            crate::vm::call(cx, reject, Value::UNDEFINED, &[reason])?;
            Ok(promise)
        }
        Err(throw) => Err(throw),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Combinator {
    All,
    AllSettled,
    Any,
    Race,
}

/// The shared state of the element functions.
mod state {
    pub(super) const VALUES: usize = 0;
    pub(super) const REMAINING: usize = 1;
    pub(super) const RESOLVE: usize = 3;
    pub(super) const REJECT: usize = 4;
    /// The keys of `allKeyed` and `allSettledKeyed`, else `undefined`.
    pub(super) const KEYS: usize = 5;
}

fn shared_state(
    cx: &mut Cx<'_>,
    values: ObjectId,
    keys: Value,
    capability: [Value; 3],
) -> Result<ObjectId, Throw> {
    native_data(
        cx,
        &[
            Value::object(values),
            Value::int32(1),
            capability[0],
            capability[1],
            capability[2],
            keys,
        ],
    )
}

/// Adds `by` to the remaining count and returns it.
fn count(cx: &mut Cx<'_>, shared: ObjectId, by: i32) -> i32 {
    let remaining = cx
        .heap
        .internal_slot(shared, state::REMAINING)
        .as_int32()
        .unwrap_or(0)
        + by;
    cx.heap
        .set_internal_slot(shared, state::REMAINING, Value::int32(remaining));
    remaining
}

/// The fulfilment and rejection handlers of element `index`, rooted.
fn handlers(
    cx: &mut Cx<'_>,
    kind: Combinator,
    shared: ObjectId,
    index: u32,
    capability: [Value; 3],
) -> Result<(Value, Value), Throw> {
    let handlers = match kind {
        Combinator::Race => (capability[1], capability[2]),
        Combinator::All => (
            element_closure(cx, Native::PromiseAllResolveElement, shared, index)?,
            capability[2],
        ),
        Combinator::AllSettled => {
            // 27.2.4.2.1 step 8: both halves share one `alreadyCalled`
            // record.
            let called = native_data(cx, &[Value::FALSE])?;
            root(cx, Value::object(called));
            let fulfilled = settled_closure(
                cx,
                Native::PromiseAllSettledResolveElement,
                shared,
                index,
                called,
            )?;
            root(cx, fulfilled);
            let rejected = settled_closure(
                cx,
                Native::PromiseAllSettledRejectElement,
                shared,
                index,
                called,
            )?;
            (fulfilled, rejected)
        }
        Combinator::Any => (
            capability[1],
            element_closure(cx, Native::PromiseAnyRejectElement, shared, index)?,
        ),
    };
    root(cx, handlers.0);
    root(cx, handlers.1);
    Ok(handlers)
}

/// `Promise.allKeyed` and `allSettledKeyed` (the await-dictionary proposal):
/// `all` and `allSettled` over an object's enumerable own properties.
fn keyed_combinator(cx: &mut Cx<'_>, site: CallSite, kind: Combinator) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    let capability = jobs::new_capability(cx, constructor)?;
    let promises = site.arg(cx, 0);
    let outcome = (|| {
        let resolve = internal::get_method(cx, constructor, Names::key(cx.realm.names.resolve))?
            .ok_or_else(|| {
                error::worded(cx, "not a function", |_| {
                    "Promise resolve or reject function is not callable".into()
                })
            })?;
        root(cx, resolve);
        let Some(promises) = promises.as_object() else {
            return Err(error::type_error(cx, "not an object"));
        };
        perform_keyed(cx, kind, constructor, resolve, capability, promises)
    })();
    match outcome {
        Ok(()) => Ok(capability[0]),
        Err(Throw(reason)) if error::catchable(cx) => {
            root(cx, reason);
            crate::vm::call(cx, capability[2], Value::UNDEFINED, &[reason])?;
            Ok(capability[0])
        }
        Err(throw) => Err(throw),
    }
}

/// `PerformPromiseAllKeyed`.
fn perform_keyed(
    cx: &mut Cx<'_>,
    kind: Combinator,
    constructor: Value,
    resolve: Value,
    capability: [Value; 3],
    promises: ObjectId,
) -> Result<(), Throw> {
    let all_keys = internal::own_property_keys(cx, promises)?;
    let values = internal::array_create(cx, 0)?;
    root(cx, Value::object(values));
    let keys = internal::array_create(cx, 0)?;
    root(cx, Value::object(keys));
    let shared = shared_state(cx, values, Value::object(keys), capability)?;
    root(cx, Value::object(shared));
    let mut index = 0u32;
    for key in all_keys {
        let enumerable = internal::get_own_property(cx, promises, key)?
            .is_some_and(|descriptor| descriptor.enumerable == Some(true));
        if !enumerable {
            continue;
        }
        define_element(cx, keys, index, crate::vm::proxy::key_value(key))?;
        define_element(cx, values, index, Value::UNDEFINED)?;
        let value = internal::get(cx, promises, key, Value::object(promises))?;
        root(cx, value);
        let next_promise = crate::vm::call(cx, resolve, constructor, &[value])?;
        root(cx, next_promise);
        let (on_fulfilled, on_rejected) = handlers(cx, kind, shared, index, capability)?;
        count(cx, shared, 1);
        let then = Names::key(cx.realm.names.then);
        internal::invoke(cx, next_promise, then, &[on_fulfilled, on_rejected])?;
        index += 1;
    }
    if count(cx, shared, -1) == 0 {
        finish(cx, shared)?;
    }
    Ok(())
}

/// Resolves the capability with the values list: as a fresh array, or as
/// `CreateKeyedPromiseCombinatorResultObject` for the keyed forms.
fn finish(cx: &mut Cx<'_>, shared: ObjectId) -> Result<Value, Throw> {
    let values = cx
        .heap
        .internal_slot(shared, state::VALUES)
        .as_object()
        .expect("values");
    let resolve = cx.heap.internal_slot(shared, state::RESOLVE);
    let result = match cx.heap.internal_slot(shared, state::KEYS).as_object() {
        Some(keys) => keyed_result(cx, keys, values)?,
        None => array_from_list(cx, values)?,
    };
    root(cx, result);
    crate::vm::call(cx, resolve, Value::UNDEFINED, &[result])
}

fn keyed_result(cx: &mut Cx<'_>, keys: ObjectId, values: ObjectId) -> Result<Value, Throw> {
    let length_key = Names::key(cx.realm.names.length);
    let length = internal::get(cx, keys, length_key, Value::object(keys))?
        .as_f64()
        .unwrap_or(0.0) as u32;
    let object = cx
        .heap
        .alloc_object(ObjectKind::Ordinary, None, 0)
        .map_err(|error| error::heap_error(cx, error))?;
    root(cx, Value::object(object));
    for index in 0..length {
        let index = internal::index_key(cx, index)?;
        let key = internal::get(cx, keys, index, Value::object(keys))?;
        let key = ops::to_property_key(cx, key)?;
        let value = internal::get(cx, values, index, Value::object(values))?;
        internal::create_data_property(cx, object, key, value)?;
    }
    Ok(Value::object(object))
}

/// `Promise.all`, `allSettled`, `any` and `race`: `PerformPromiseX` over the
/// iterable, with the capability rejected on an abrupt completion.
fn combinator(cx: &mut Cx<'_>, site: CallSite, kind: Combinator) -> Result<Value, Throw> {
    let constructor = site.this(cx);
    let capability = jobs::new_capability(cx, constructor)?;
    let iterable = site.arg(cx, 0);
    let outcome = (|| {
        let resolve = internal::get_method(cx, constructor, Names::key(cx.realm.names.resolve))?
            .ok_or_else(|| {
                error::worded(cx, "not a function", |_| {
                    "Promise resolve or reject function is not callable".into()
                })
            })?;
        root(cx, resolve);
        let mut record = iter::get_iterator(cx, iterable)?;
        let result = perform(cx, kind, constructor, resolve, capability, &mut record);
        match result {
            Ok(value) => Ok(value),
            Err((throw, from_iterator)) => {
                if !from_iterator {
                    iter::close(cx, &record, Err(throw))?;
                }
                Err(throw)
            }
        }
    })();
    match outcome {
        Ok(value) => Ok(value),
        Err(Throw(reason)) if error::catchable(cx) => {
            root(cx, reason);
            crate::vm::call(cx, capability[2], Value::UNDEFINED, &[reason])?;
            Ok(capability[0])
        }
        Err(throw) => Err(throw),
    }
}

/// The loop of a combinator. An error carries whether it came from the
/// iterator itself or after it finished (it then is not closed).
fn perform(
    cx: &mut Cx<'_>,
    kind: Combinator,
    constructor: Value,
    resolve: Value,
    capability: [Value; 3],
    record: &mut iter::Iter,
) -> Result<Value, (Throw, bool)> {
    // The `values` List (or `errors`), as an array no script sees: the
    // result is a fresh array made from it (CreateArrayFromList).
    let values = internal::array_create(cx, 0).map_err(|throw| (throw, false))?;
    root(cx, Value::object(values));
    let shared =
        shared_state(cx, values, Value::UNDEFINED, capability).map_err(|throw| (throw, false))?;
    root(cx, Value::object(shared));
    let mut index = 0u32;
    loop {
        let next = match iter::step(cx, record) {
            Ok(next) => next,
            Err(throw) => return Err((throw, true)),
        };
        let Some(value) = next else {
            break;
        };
        root(cx, value);
        let step = (|| {
            if kind != Combinator::Race {
                define_element(cx, values, index, Value::UNDEFINED)?;
            }
            let next_promise = crate::vm::call(cx, resolve, constructor, &[value])?;
            root(cx, next_promise);
            let (on_fulfilled, on_rejected) = handlers(cx, kind, shared, index, capability)?;
            if kind != Combinator::Race {
                count(cx, shared, 1);
            }
            let key = Names::key(cx.realm.names.then);
            internal::invoke(cx, next_promise, key, &[on_fulfilled, on_rejected])?;
            Ok(())
        })();
        step.map_err(|throw| (throw, false))?;
        index += 1;
    }
    if kind == Combinator::Race {
        return Ok(capability[0]);
    }
    if count(cx, shared, -1) == 0 {
        let settle = (|| {
            if kind == Combinator::Any {
                let array = array_from_list(cx, values)?;
                let error = aggregate_error(cx, array)?;
                crate::vm::call(cx, capability[2], Value::UNDEFINED, &[error])?;
            } else {
                finish(cx, shared)?;
            }
            Ok(())
        })();
        // The iterator is done: it is not closed.
        settle.map_err(|throw| (throw, true))?;
    }
    Ok(capability[0])
}

/// Sets element `index` of a values list.
fn define_element(
    cx: &mut Cx<'_>,
    values: ObjectId,
    index: u32,
    value: Value,
) -> Result<(), Throw> {
    let key = internal::index_key(cx, index)?;
    internal::create_data_property(cx, values, key, value)?;
    Ok(())
}

/// CreateArrayFromList of a values list: a fresh array with its elements.
fn array_from_list(cx: &mut Cx<'_>, list: ObjectId) -> Result<Value, Throw> {
    let length_key = Names::key(cx.realm.names.length);
    let length = internal::get(cx, list, length_key, Value::object(list))?
        .as_f64()
        .unwrap_or(0.0) as u32;
    let array = internal::array_create(cx, 0)?;
    root(cx, Value::object(array));
    for index in 0..length {
        let key = internal::index_key(cx, index)?;
        let value = internal::get(cx, list, key, Value::object(list))?;
        internal::create_data_property(cx, array, key, value)?;
    }
    Ok(Value::object(array))
}

/// An `AggregateError` whose `errors` is the array `errors`.
fn aggregate_error(cx: &mut Cx<'_>, errors: Value) -> Result<Value, Throw> {
    let error = crate::vm::error::new_bare_error(cx, crate::ErrorKind::Aggregate)
        .map_err(|error| error::heap_error(cx, error))?;
    root(cx, error);
    let key = Names::key(cx.realm.names.errors);
    cx.heap
        .add_property(
            error.as_object().unwrap(),
            key,
            PropertyFlags::data(true, false, true),
            errors,
        )
        .map_err(|error| error::heap_error(cx, error))?;
    Ok(error)
}

/// An element closure: its own record holds the shared state, its index and
/// whether it has been called.
fn element_closure(
    cx: &mut Cx<'_>,
    native: Native,
    shared: ObjectId,
    index: u32,
) -> Result<Value, Throw> {
    let data = native_data(
        cx,
        &[
            Value::object(shared),
            Value::int32(index as i32),
            Value::FALSE,
        ],
    )?;
    native_closure(cx, native, data).map(Value::object)
}

/// An `allSettled` element closure, whose already-called flag is the record
/// `called` it shares with its other half.
fn settled_closure(
    cx: &mut Cx<'_>,
    native: Native,
    shared: ObjectId,
    index: u32,
    called: ObjectId,
) -> Result<Value, Throw> {
    let data = native_data(
        cx,
        &[
            Value::object(shared),
            Value::int32(index as i32),
            Value::object(called),
        ],
    )?;
    native_closure(cx, native, data).map(Value::object)
}

/// Whether the element function has been called (its own flag, or the
/// record it shares).
fn already_called(cx: &mut Cx<'_>, site: &CallSite) -> bool {
    match site.data(cx, 2).as_object() {
        Some(record) => cx.heap.internal_slot(record, 0) == Value::TRUE,
        None => site.data(cx, 2) == Value::TRUE,
    }
}

fn set_called(cx: &mut Cx<'_>, site: &CallSite) {
    match site.data(cx, 2).as_object() {
        Some(record) => cx.heap.set_internal_slot(record, 0, Value::TRUE),
        None => site.set_data(cx, 2, Value::TRUE),
    }
}

/// The common part of the element functions: once only, store the element,
/// and settle when the last one arrives.
fn element(cx: &mut Cx<'_>, site: CallSite, element: Value, any: bool) -> Result<Value, Throw> {
    if already_called(cx, &site) {
        return Ok(Value::UNDEFINED);
    }
    set_called(cx, &site);
    let shared = site.data(cx, 0).as_object().expect("shared state");
    let index = site.data(cx, 1).as_int32().unwrap_or(0) as u32;
    let values = cx
        .heap
        .internal_slot(shared, state::VALUES)
        .as_object()
        .expect("values");
    define_element(cx, values, index, element)?;
    if count(cx, shared, -1) == 0 {
        if any {
            let array = array_from_list(cx, values)?;
            let reject = cx.heap.internal_slot(shared, state::REJECT);
            let error = aggregate_error(cx, array)?;
            return crate::vm::call(cx, reject, Value::UNDEFINED, &[error]);
        }
        return finish(cx, shared);
    }
    Ok(Value::UNDEFINED)
}

pub(super) fn all_resolve_element(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let value = site.arg(cx, 0);
    element(cx, site, value, false)
}

/// `{ status, value }` or `{ status, reason }`.
fn settled_record(cx: &mut Cx<'_>, rejected: bool, value: Value) -> Result<Value, Throw> {
    let object = super::new_plain(cx, 2)?;
    root(cx, Value::object(object));
    let names = cx.realm.names;
    let (status, field) = if rejected {
        (names.rejected, names.reason)
    } else {
        (names.fulfilled, names.value)
    };
    let heap = &mut *cx.heap;
    heap.add_property(
        object,
        Names::key(names.status),
        PropertyFlags::DEFAULT,
        Value::string(status),
    )
    .and_then(|()| heap.add_property(object, Names::key(field), PropertyFlags::DEFAULT, value))
    .map_err(|error| error::heap_error(cx, error))?;
    Ok(Value::object(object))
}

pub(super) fn all_settled_resolve_element(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let value = site.arg(cx, 0);
    if already_called(cx, &site) {
        return Ok(Value::UNDEFINED);
    }
    let record = settled_record(cx, false, value)?;
    element(cx, site, record, false)
}

pub(super) fn all_settled_reject_element(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let value = site.arg(cx, 0);
    if already_called(cx, &site) {
        return Ok(Value::UNDEFINED);
    }
    let record = settled_record(cx, true, value)?;
    element(cx, site, record, false)
}

pub(super) fn any_reject_element(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let value = site.arg(cx, 0);
    element(cx, site, value, true)
}

pub(super) fn all(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    combinator(cx, site, Combinator::All)
}

pub(super) fn all_settled(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    combinator(cx, site, Combinator::AllSettled)
}

pub(super) fn any(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    combinator(cx, site, Combinator::Any)
}

pub(super) fn race(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    combinator(cx, site, Combinator::Race)
}

pub(super) fn all_keyed(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    keyed_combinator(cx, site, Combinator::All)
}

pub(super) fn all_settled_keyed(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    keyed_combinator(cx, site, Combinator::AllSettled)
}
