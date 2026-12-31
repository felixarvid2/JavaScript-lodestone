//! The job queue and the promise machinery.
//!
//! A promise is a [`InternalTag::Promise`] object whose internal slots are
//! its state, its result, whether it is handled, and then its pending
//! `then` records. A `then` record ([`InternalTag::PromiseReaction`]) holds
//! the capability (promise, resolve, reject; `undefined` when there is
//! none) and the fulfill and reject handlers. An `await` has no record: the
//! suspended activation it resumes takes its place. Nothing drains the queue implicitly: the host calls
//! [`run_jobs`] at its boundary.

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::any::Any;

use super::error;
use super::object;
use super::ops;
use super::property;
use super::{Cx, Throw};
use crate::builtins::{Native, native_closure, native_data};
use crate::heap::object::{InternalData, InternalTag, ObjectKind};
use crate::runtime::{Intrinsic, Names};
use crate::value::{ObjectId, Value};

/// One pending job. Every value it names is a root until it runs.
#[derive(Clone, Debug)]
pub(crate) enum Job {
    /// `PromiseReactionJob`: a `then` record, or the activation an `await`
    /// suspended, and the settled value.
    Reaction {
        record: ObjectId,
        argument: Value,
        rejected: bool,
    },
    /// `PromiseResolveThenableJob`.
    Thenable {
        promise: ObjectId,
        thenable: Value,
        then: Value,
        /// What the embedder noted when the job was made.
        registered: Option<Rc<dyn Any>>,
    },
    /// A plain call (finalization callbacks).
    Call {
        function: Value,
        this: Value,
        args: Vec<Value>,
    },
    /// Taken by the embedder, which runs jobs in its own order.
    Taken,
}

/// The pending jobs, oldest first. A job's place in the order of all jobs
/// names it to an embedder that schedules them itself.
#[derive(Debug, Default)]
pub(crate) struct JobQueue {
    queue: VecDeque<(u32, Job)>,
    /// The running realm, which a job pushed now runs in.
    pub(crate) realm: u32,
    /// How many jobs have left the queue: the first one's number.
    first: u64,
    /// The number of the first job the embedder has not heard of.
    pub(crate) unannounced: u64,
}

impl JobQueue {
    pub(crate) fn push_back(&mut self, job: Job) {
        self.queue.push_back((self.realm, job));
    }

    /// The oldest job and its realm.
    pub(crate) fn pop_front(&mut self) -> Option<(u32, Job)> {
        loop {
            let (realm, job) = self.queue.pop_front()?;
            self.first += 1;
            if !matches!(job, Job::Taken) {
                return Some((realm, job));
            }
        }
    }

    /// The number the next job gets.
    pub(crate) fn next(&self) -> u64 {
        self.first + self.queue.len() as u64
    }

    fn take(&mut self, number: u64) -> Option<(u32, Job)> {
        let index = usize::try_from(number.checked_sub(self.first)?).ok()?;
        let entry = self.queue.get_mut(index)?;
        let (realm, job) = (entry.0, core::mem::replace(&mut entry.1, Job::Taken));
        while matches!(self.queue.front(), Some((_, Job::Taken))) {
            self.queue.pop_front();
            self.first += 1;
        }
        (!matches!(job, Job::Taken)).then_some((realm, job))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Job> {
        self.queue.iter().map(|(_, job)| job)
    }

    /// The realms of the queued jobs.
    pub(crate) fn realms(&self) -> impl Iterator<Item = u32> {
        self.queue.iter().map(|&(realm, _)| realm)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub(crate) fn capacity(&self) -> usize {
        self.queue.capacity()
    }
}

impl Extend<Job> for JobQueue {
    fn extend<T: IntoIterator<Item = Job>>(&mut self, jobs: T) {
        let realm = self.realm;
        self.queue.extend(jobs.into_iter().map(|job| (realm, job)));
    }
}

impl Job {
    pub(crate) fn trace(&self, stack: &mut Vec<Value>) {
        match self {
            Job::Reaction {
                record, argument, ..
            } => {
                stack.push(Value::object(*record));
                stack.push(*argument);
            }
            Job::Thenable {
                promise,
                thenable,
                then,
                ..
            } => {
                stack.push(Value::object(*promise));
                stack.push(*thenable);
                stack.push(*then);
            }
            Job::Call {
                function,
                this,
                args,
            } => {
                stack.push(*function);
                stack.push(*this);
                stack.extend_from_slice(args);
            }
            Job::Taken => {}
        }
    }
}

/// The states in a promise's slot 0.
pub(crate) const PENDING: i32 = 0;
pub(crate) const FULFILLED: i32 = 1;
pub(crate) const REJECTED: i32 = 2;

const STATE: usize = 0;
const RESULT: usize = 1;
pub(crate) const HANDLED: usize = 2;
const REACTIONS: usize = 3;

/// A `then` record's slots.
const CAPABILITY_PROMISE: usize = 0;
const CAPABILITY_RESOLVE: usize = 1;
const CAPABILITY_REJECT: usize = 2;
const ON_FULFILLED: usize = 3;
const ON_REJECTED: usize = 4;

fn root(cx: &mut Cx<'_>, value: Value) {
    cx.heap.roots().push(value);
}

/// Whether `value` is a promise.
pub(crate) fn is_promise(cx: &Cx<'_>, value: Value) -> bool {
    value
        .as_object()
        .is_some_and(|object| cx.heap.internal_tag(object) == InternalTag::Promise)
}

pub(crate) fn state(cx: &Cx<'_>, promise: ObjectId) -> i32 {
    cx.heap
        .internal_slot(promise, STATE)
        .as_int32()
        .unwrap_or(PENDING)
}

pub(crate) fn result(cx: &Cx<'_>, promise: ObjectId) -> Value {
    cx.heap.internal_slot(promise, RESULT)
}

/// A pending promise with `prototype`.
pub(crate) fn new_promise(cx: &mut Cx<'_>, prototype: ObjectId) -> Result<ObjectId, Throw> {
    cx.heap
        .alloc_internal_with(
            ObjectKind::Builtin,
            InternalTag::Promise,
            Some(prototype),
            0,
            &[Value::int32(PENDING), Value::UNDEFINED, Value::FALSE],
            0,
            // Most promises get one reaction.
            REACTIONS + 1,
            0,
            InternalData::default,
        )
        .map_err(|error| error::heap_error(cx, error))
}

/// `CreateResolvingFunctions(promise)`: two closures over one shared record
/// (the promise, then whether either has run).
pub(crate) fn resolving_functions(
    cx: &mut Cx<'_>,
    promise: ObjectId,
) -> Result<(ObjectId, ObjectId), Throw> {
    let data = native_data(cx, &[Value::object(promise), Value::FALSE])?;
    root(cx, Value::object(data));
    let resolve = native_closure(cx, Native::PromiseResolveFunction, data)?;
    root(cx, Value::object(resolve));
    let reject = native_closure(cx, Native::PromiseRejectFunction, data)?;
    root(cx, Value::object(reject));
    Ok((resolve, reject))
}

/// The `resolve` half of the resolving functions: once only.
pub(crate) fn resolve_function(
    cx: &mut Cx<'_>,
    site: super::native::CallSite,
) -> Result<Value, Throw> {
    if site.data(cx, 1) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    site.set_data(cx, 1, Value::TRUE);
    let promise = site.data(cx, 0).as_object().expect("a promise");
    let resolution = site.arg(cx, 0);
    resolve_promise(cx, promise, resolution)?;
    Ok(Value::UNDEFINED)
}

/// The `reject` half of the resolving functions: once only.
pub(crate) fn reject_function(
    cx: &mut Cx<'_>,
    site: super::native::CallSite,
) -> Result<Value, Throw> {
    if site.data(cx, 1) == Value::TRUE {
        return Ok(Value::UNDEFINED);
    }
    site.set_data(cx, 1, Value::TRUE);
    let promise = site.data(cx, 0).as_object().expect("a promise");
    let reason = site.arg(cx, 0);
    reject_promise(cx, promise, reason);
    Ok(Value::UNDEFINED)
}

/// The steps of a promise resolve function after the already-resolved
/// check: self-resolution rejects, a thenable is followed by a job, anything
/// else fulfills.
pub(crate) fn resolve_promise(
    cx: &mut Cx<'_>,
    promise: ObjectId,
    resolution: Value,
) -> Result<(), Throw> {
    if resolution == Value::object(promise) {
        let error = error::type_error(cx, "promise self resolution");
        reject_promise(cx, promise, error.0);
        return Ok(());
    }
    if resolution.as_object().is_none() {
        fulfill_promise(cx, promise, resolution);
        return Ok(());
    }
    let mark = cx.heap.roots().mark();
    root(cx, resolution);
    let then = property::get_known(cx, resolution, Names::key(cx.realm.names.then));
    let result = match then {
        Err(Throw(thrown)) if error::catchable(cx) => {
            reject_promise(cx, promise, thrown);
            Ok(())
        }
        Err(throw) => Err(throw),
        Ok(then) if ops::is_callable(cx.heap, then) => {
            root(cx, Value::object(promise));
            root(cx, then);
            let registered = register(cx, then);
            cx.heap.jobs.push_back(Job::Thenable {
                promise,
                thenable: resolution,
                then,
                registered,
            });
            Ok(())
        }
        Ok(_) => {
            fulfill_promise(cx, promise, resolution);
            Ok(())
        }
    };
    cx.heap.roots().truncate(mark);
    result
}

/// `FulfillPromise`.
pub(crate) fn fulfill_promise(cx: &mut Cx<'_>, promise: ObjectId, value: Value) {
    settle(cx, promise, FULFILLED, value);
}

/// `RejectPromise`.
pub(crate) fn reject_promise(cx: &mut Cx<'_>, promise: ObjectId, reason: Value) {
    settle(cx, promise, REJECTED, reason);
}

fn settle(cx: &mut Cx<'_>, promise: ObjectId, state: i32, value: Value) {
    let internal = cx.heap.internal_mut(promise);
    if internal.slots[STATE].as_int32() != Some(PENDING) {
        return;
    }
    internal.slots[STATE] = Value::int32(state);
    internal.slots[RESULT] = value;
    let rejected = state == REJECTED;
    if rejected && internal.slots[HANDLED] != Value::TRUE {
        track_rejection(cx, promise, crate::host::RejectionEvent::Rejected);
    }
    for slot in REACTIONS..cx.heap.internal(promise).slots.len() {
        let record = cx.heap.internal_slot(promise, slot);
        cx.heap.jobs.push_back(Job::Reaction {
            record: record.as_object().expect("a reaction"),
            argument: value,
            rejected,
        });
    }
    cx.heap.internal_mut(promise).slots.truncate(REACTIONS);
}

/// `HostPromiseRejectionTracker`: tells the host and, while the embedder
/// tracks rejections, keeps the unhandled ones.
#[cold]
pub(crate) fn track_rejection(
    cx: &mut Cx<'_>,
    promise: ObjectId,
    event: crate::host::RejectionEvent,
) {
    let value = Value::object(promise);
    if cx.host.track_rejections {
        match event {
            crate::host::RejectionEvent::Rejected => cx.heap.rejections.push(value),
            crate::host::RejectionEvent::Handled => cx.heap.rejections.retain(|&p| p != value),
        }
    }
    if cx.host.embedder.is_some() {
        let mut files: Vec<Option<alloc::string::String>> = Vec::new();
        for frame in cx.heap.vm.frames.iter().rev() {
            let unit = cx.unit(frame.unit);
            let file = unit.filename();
            if files.last().is_none_or(|last| last.as_deref() != file) {
                files.push(file.map(Into::into));
            }
        }
        cx.heap.rejection_events.push(super::embedder::Rejection {
            event,
            promise: value,
            realm: crate::RealmId(cx.heap.realm),
            files,
        });
    }
    cx.host.hooks.promise_rejection(event, value);
}

/// `PerformPromiseThen(promise, onFulfilled, onRejected, capability)`; the
/// handlers are dropped unless callable.
pub(crate) fn perform_then(
    cx: &mut Cx<'_>,
    promise: ObjectId,
    on_fulfilled: Value,
    on_rejected: Value,
    capability: Option<[Value; 3]>,
) -> Result<(), Throw> {
    let on_fulfilled = if ops::is_callable(cx.heap, on_fulfilled) {
        on_fulfilled
    } else {
        Value::UNDEFINED
    };
    let on_rejected = if ops::is_callable(cx.heap, on_rejected) {
        on_rejected
    } else {
        Value::UNDEFINED
    };
    let [cap_promise, cap_resolve, cap_reject] = capability.unwrap_or([Value::UNDEFINED; 3]);
    let mut data = InternalData::None;
    if cx.host.embedder.is_some() {
        let handler = if on_fulfilled.is_undefined() {
            on_rejected
        } else {
            on_fulfilled
        };
        if !handler.is_undefined() {
            let mark = cx.heap.roots().mark();
            for value in [
                Value::object(promise),
                cap_promise,
                cap_resolve,
                cap_reject,
                on_fulfilled,
                on_rejected,
            ] {
                root(cx, value);
            }
            if let Some(registered) = register(cx, handler) {
                data = InternalData::HostData(registered);
            }
            cx.heap.roots().truncate(mark);
        }
    }
    let record = cx
        .heap
        .alloc_internal(
            ObjectKind::Builtin,
            InternalTag::PromiseReaction,
            None,
            0,
            &[
                cap_promise,
                cap_resolve,
                cap_reject,
                on_fulfilled,
                on_rejected,
            ],
            data,
            0,
        )
        .map_err(|error| error::heap_error(cx, error))?;
    react(cx, promise, record)
}

/// The end of `PerformPromiseThen`: `record`, a `then` record or the
/// activation of an `await`, is queued when `promise` settles or, if it has,
/// now.
fn react(cx: &mut Cx<'_>, promise: ObjectId, record: ObjectId) -> Result<(), Throw> {
    match state(cx, promise) {
        PENDING => {
            cx.heap
                .push_internal_slot(promise, Value::object(record))
                .map_err(|error| error::heap_error(cx, error))?;
        }
        state => {
            if state == REJECTED && cx.heap.internal_slot(promise, HANDLED) != Value::TRUE {
                track_rejection(cx, promise, crate::host::RejectionEvent::Handled);
            }
            let argument = result(cx, promise);
            cx.heap.jobs.push_back(Job::Reaction {
                record,
                argument,
                rejected: state == REJECTED,
            });
        }
    }
    cx.heap.set_internal_slot(promise, HANDLED, Value::TRUE);
    Ok(())
}

/// `Await(value)` for the activation `record`, which resumes in a later job:
/// `PromiseResolve(%Promise%, value)`, then the reaction. Nothing sees the
/// promise a primitive would get, so none is made. The caller roots both and
/// releases what is rooted here.
pub(crate) fn await_activation(
    cx: &mut Cx<'_>,
    value: Value,
    record: ObjectId,
) -> Result<(), Throw> {
    if value.as_object().is_none() {
        cx.heap.jobs.push_back(Job::Reaction {
            record,
            argument: value,
            rejected: false,
        });
        return Ok(());
    }
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let promise = promise_resolve(cx, constructor, value)?;
    root(cx, promise);
    react(cx, promise.as_object().expect("a promise"), record)
}

/// The promise of a capability of the intrinsic constructor, rooted, when
/// `constructor` is that one. Its resolving functions would be known to
/// nobody else and called once: the caller settles the promise itself.
pub(crate) fn own_promise(cx: &mut Cx<'_>, constructor: Value) -> Result<Option<ObjectId>, Throw> {
    if constructor != Value::object(cx.realm.intrinsic(Intrinsic::Promise)) {
        return Ok(None);
    }
    let prototype = cx.realm.intrinsic(Intrinsic::PromisePrototype);
    let promise = new_promise(cx, prototype)?;
    root(cx, Value::object(promise));
    Ok(Some(promise))
}

/// The realm that a `then` record names by its number, for the collector.
pub(crate) fn reaction_realm(record: &crate::heap::object::Internal) -> Option<u32> {
    let resolve = record.slots.get(CAPABILITY_RESOLVE)?;
    resolve.as_int32().map(|realm| realm as u32)
}

/// [`new_capability`] for a `then` record, which only [`reaction_job`] reads:
/// an intrinsic promise has, for its two functions, the number of their
/// realm.
pub(crate) fn then_capability(cx: &mut Cx<'_>, constructor: Value) -> Result<[Value; 3], Throw> {
    match own_promise(cx, constructor)? {
        Some(promise) => Ok([
            Value::object(promise),
            Value::int32(cx.heap.realm as i32),
            Value::UNDEFINED,
        ]),
        None => new_capability(cx, constructor),
    }
}

/// `NewPromiseCapability(C)`: `[promise, resolve, reject]`, rooted. The
/// intrinsic constructor is built directly.
pub(crate) fn new_capability(cx: &mut Cx<'_>, constructor: Value) -> Result<[Value; 3], Throw> {
    if let Some(promise) = own_promise(cx, constructor)? {
        let (resolve, reject) = resolving_functions(cx, promise)?;
        return Ok([
            Value::object(promise),
            Value::object(resolve),
            Value::object(reject),
        ]);
    }
    if !object::is_constructor(cx, constructor) {
        // QuickJS's callers require an object first.
        if constructor.as_object().is_none() {
            return Err(error::non_object(cx, "Promise"));
        }
        return Err(error::not_a_constructor(cx, constructor));
    }
    let data = native_data(cx, &[Value::UNDEFINED, Value::UNDEFINED])?;
    root(cx, Value::object(data));
    let executor = native_closure(cx, Native::PromiseCapabilityExecutor, data)?;
    root(cx, Value::object(executor));
    let promise = super::construct(cx, constructor, &[Value::object(executor)], constructor)?;
    root(cx, promise);
    let resolve = cx.heap.internal_slot(data, 0);
    let reject = cx.heap.internal_slot(data, 1);
    if !ops::is_callable(cx.heap, resolve) || !ops::is_callable(cx.heap, reject) {
        return Err(error::worded(cx, "not a function", |_| {
            "Promise resolve or reject function is not callable".into()
        }));
    }
    Ok([promise, resolve, reject])
}

/// `GetCapabilitiesExecutor`'s function.
pub(crate) fn capability_executor(
    cx: &mut Cx<'_>,
    site: super::native::CallSite,
) -> Result<Value, Throw> {
    if !site.data(cx, 0).is_undefined() || !site.data(cx, 1).is_undefined() {
        return Err(error::type_error(cx, "resolving function already set"));
    }
    let (resolve, reject) = (site.arg(cx, 0), site.arg(cx, 1));
    site.set_data(cx, 0, resolve);
    site.set_data(cx, 1, reject);
    Ok(Value::UNDEFINED)
}

/// `PromiseResolve(C, x)`.
pub(crate) fn promise_resolve(
    cx: &mut Cx<'_>,
    constructor: Value,
    value: Value,
) -> Result<Value, Throw> {
    if is_promise(cx, value) {
        let key = Names::key(cx.realm.names.constructor);
        let value_constructor = property::get_known(cx, value, key)?;
        if value_constructor == constructor {
            return Ok(value);
        }
    }
    if let Some(promise) = own_promise(cx, constructor)? {
        resolve_promise(cx, promise, value)?;
        return Ok(Value::object(promise));
    }
    let [promise, resolve, _] = new_capability(cx, constructor)?;
    super::call(cx, resolve, Value::UNDEFINED, &[value])?;
    Ok(promise)
}

/// `Await(value)` for a native continuation: `PromiseResolve`, then
/// `on_fulfilled` or `on_rejected` in a later job. `value` is rooted here.
pub(crate) fn await_then(
    cx: &mut Cx<'_>,
    value: Value,
    on_fulfilled: Value,
    on_rejected: Value,
) -> Result<(), Throw> {
    root(cx, value);
    let constructor = Value::object(cx.realm.intrinsic(Intrinsic::Promise));
    let promise = promise_resolve(cx, constructor, value)?;
    root(cx, promise);
    perform_then(
        cx,
        promise.as_object().expect("a promise"),
        on_fulfilled,
        on_rejected,
        None,
    )
}

/// `HostMakeJobCallback`: what the embedder notes for `callback`. The caller
/// keeps its values alive.
#[inline]
fn register(cx: &mut Cx<'_>, callback: Value) -> Option<Rc<dyn Any>> {
    let embedder = Rc::clone(cx.host.embedder.as_ref()?);
    embedder.register_callback(&mut crate::NativeCx::from_cx(cx), callback)
}

/// `HostCallJobCallback`.
#[inline]
fn call_registered(
    cx: &mut Cx<'_>,
    callback: Value,
    registered: Option<Rc<dyn Any>>,
    this: Value,
    args: &[Value],
) -> Result<Value, Throw> {
    match (&cx.host.embedder, registered) {
        (Some(embedder), Some(registered)) => {
            let embedder = Rc::clone(embedder);
            let cx = &mut crate::NativeCx::from_cx(cx);
            embedder.call_callback(cx, callback, &registered, this, args)
        }
        _ => super::call(cx, callback, this, args),
    }
}

/// Runs job `number` (nothing, if it has run), then `ClearKeptObjects`.
pub(crate) fn run_numbered(cx: &mut Cx<'_>, number: u64) -> Result<(), Throw> {
    let Some((realm, job)) = cx.heap.jobs.take(number) else {
        return Ok(());
    };
    let result = cx.in_realm(realm, |cx| run_job(cx, job));
    cx.heap.kept.clear();
    result
}

/// Runs one job.
fn run_job(cx: &mut Cx<'_>, job: Job) -> Result<(), Throw> {
    let mark = cx.heap.roots().mark();
    if let Job::Reaction {
        record, argument, ..
    } = &job
    {
        root(cx, Value::object(*record));
        root(cx, *argument);
    } else {
        let mut values = Vec::new();
        job.trace(&mut values);
        for value in values {
            root(cx, value);
        }
    }
    let result = match job {
        Job::Reaction {
            record,
            argument,
            rejected,
        } => reaction_job(cx, record, argument, rejected),
        Job::Thenable {
            promise,
            thenable,
            then,
            registered,
        } => (|| {
            let (resolve, reject) = resolving_functions(cx, promise)?;
            if let Err(Throw(thrown)) = call_registered(
                cx,
                then,
                registered,
                thenable,
                &[Value::object(resolve), Value::object(reject)],
            ) {
                if !error::catchable(cx) {
                    return Err(Throw(thrown));
                }
                super::call(cx, Value::object(reject), Value::UNDEFINED, &[thrown])?;
            }
            Ok(())
        })(),
        Job::Call {
            function,
            this,
            args,
        } => super::call(cx, function, this, &args).map(|_| ()),
        Job::Taken => Ok(()),
    };
    cx.heap.roots().truncate(mark);
    result
}

/// `PromiseReactionJob`.
fn reaction_job(
    cx: &mut Cx<'_>,
    record: ObjectId,
    argument: Value,
    rejected: bool,
) -> Result<(), Throw> {
    if cx.heap.internal_tag(record) != InternalTag::PromiseReaction {
        return super::suspend::resume_await(cx, record, argument, rejected);
    }
    let mut slots = [Value::UNDEFINED; ON_REJECTED + 1];
    slots.copy_from_slice(&cx.heap.internal(record).slots);
    let handler = if rejected {
        slots[ON_REJECTED]
    } else {
        slots[ON_FULFILLED]
    };
    let outcome = if handler.is_undefined() {
        if rejected {
            Err(Throw(argument))
        } else {
            Ok(argument)
        }
    } else {
        let registered = match &cx.heap.internal(record).data {
            InternalData::HostData(registered) => Some(Rc::clone(registered)),
            _ => None,
        };
        call_registered(cx, handler, registered, Value::UNDEFINED, &[argument])
    };
    if slots[CAPABILITY_PROMISE].is_undefined() {
        return Ok(());
    }
    if let Some(realm) = slots[CAPABILITY_RESOLVE].as_int32() {
        let promise = slots[CAPABILITY_PROMISE].as_object().expect("a promise");
        return match outcome {
            Ok(value) => cx.in_realm(realm as u32, |cx| resolve_promise(cx, promise, value)),
            Err(Throw(reason)) if error::catchable(cx) => {
                cx.in_realm(realm as u32, |cx| reject_promise(cx, promise, reason));
                Ok(())
            }
            Err(throw) => Err(throw),
        };
    }
    match outcome {
        Ok(value) => {
            root(cx, value);
            super::call(cx, slots[CAPABILITY_RESOLVE], Value::UNDEFINED, &[value])?;
        }
        Err(Throw(reason)) if error::catchable(cx) => {
            root(cx, reason);
            super::call(cx, slots[CAPABILITY_REJECT], Value::UNDEFINED, &[reason])?;
        }
        Err(throw) => return Err(throw),
    }
    Ok(())
}

/// Runs the oldest pending job, then `ClearKeptObjects`; `false` when the
/// queue was empty.
pub(crate) fn run_one_job(cx: &mut Cx<'_>) -> Result<bool, Throw> {
    poll_async_waits(cx);
    let Some((realm, job)) = cx.heap.jobs.pop_front() else {
        return Ok(false);
    };
    let result = cx.in_realm(realm, |cx| run_job(cx, job));
    cx.heap.kept.clear();
    result.map(|()| true)
}

/// Drains the job queue. A job that throws stops the drain and reports the
/// throw (the queue keeps the jobs after it).
pub(crate) fn run_jobs(cx: &mut Cx<'_>) -> Result<(), Throw> {
    // `ClearKeptObjects` after the script and after each job.
    cx.heap.kept.clear();
    loop {
        poll_async_waits(cx);
        let Some((realm, job)) = cx.heap.jobs.pop_front() else {
            return Ok(());
        };
        let result = cx.in_realm(realm, |cx| run_job(cx, job));
        cx.heap.kept.clear();
        result?;
    }
}

/// Settles the `Atomics.waitAsync` promises that were notified or timed out.
pub(crate) fn poll_async_waits(cx: &mut Cx<'_>) {
    if !cx.heap.async_waits.pending.is_empty() {
        crate::builtins::settle_async_waits(cx);
    }
}
