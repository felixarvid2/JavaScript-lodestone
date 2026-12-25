//! The error constructors (`Error`, the native errors, `AggregateError`,
//! `SuppressedError`)
//! with the `cause` option, `Error.prototype.toString` and `stack`,
//! `Error.isError`, `Error.captureStackTrace` and `Error.stackTraceLimit`.

use super::{Native, accessor, install_constructor, link_constructor, methods};
use crate::heap::HeapError;
use crate::heap::object::{ObjectKind, flags};
use crate::runtime::{Intrinsic, Names};
use crate::shape::PropertyFlags;
use crate::value::{ObjectId, Value};
use crate::vm::error::{self as vm_error, ErrorKind};
use crate::vm::native::CallSite;
use crate::vm::object::{self as internal, Descriptor};
use crate::vm::{Cx, Throw, iter, ops};

pub(super) fn install(cx: &mut Cx<'_>) -> Result<(), HeapError> {
    let names = cx.realm.names;
    let hidden = PropertyFlags::data(true, false, true);
    let mut error_constructor = None;
    for kind in ErrorKind::ALL {
        let prototype = cx.realm.intrinsic(kind.prototype());
        let constructor = install_constructor(cx, Native::error(kind))?;
        if let Some(error) = error_constructor {
            cx.heap.set_prototype(constructor, Some(error))?;
        } else {
            error_constructor = Some(constructor);
            methods(
                cx,
                constructor,
                &[Native::ErrorIsError, Native::ErrorCaptureStackTrace],
            )?;
            let key = Names::key(names.stack_trace_limit);
            let limit = Value::int32(vm_error::STACK_TRACE_LIMIT as i32);
            cx.heap.add_property(
                constructor,
                key,
                PropertyFlags::data(true, true, true),
                limit,
            )?;
            cx.set_intrinsic(Intrinsic::ErrorConstructor, constructor);
            // QuickJS's `js_error_proto_funcs`: `toString`, `name`,
            // `message`.
            methods(cx, prototype, &[Native::ErrorToString])?;
        }
        // Atoms interned while the runtime is created are pinned: the name
        // needs no rooting.
        let name = cx.heap.intern(kind.name())?;
        cx.heap.add_property(
            prototype,
            Names::key(names.name),
            hidden,
            Value::string(name),
        )?;
        let empty = Value::string(names.empty);
        cx.heap
            .add_property(prototype, Names::key(names.message), hidden, empty)?;
        if kind == ErrorKind::Error {
            accessor(
                cx,
                prototype,
                Names::key(names.stack),
                "stack",
                Some(Native::ErrorStackGet),
                Some(Native::ErrorStackSet),
            )?;
        }
        link_constructor(cx, constructor, prototype)?;
    }
    Ok(())
}

/// `OrdinaryCreateFromConstructor(newTarget, %NativeError.prototype%)` with
/// the error flag, then the message and the cause; the caller captures the
/// backtrace last ([`add_stack`]), as QuickJS builds the backtrace after
/// AggregateError's `errors`.
fn construct(
    cx: &mut Cx<'_>,
    site: &CallSite,
    kind: ErrorKind,
    message: Value,
    options: Value,
) -> Result<ObjectId, Throw> {
    let new_target = if site.construct {
        site.new_target
    } else {
        site.function
    };
    let prototype = internal::prototype_from_constructor(cx, new_target, kind.prototype())?;
    let object = cx
        .heap
        .alloc_object(ObjectKind::Ordinary, Some(prototype), 2)
        .map_err(|error| vm_error::heap_error(cx, error))?;
    cx.heap.set_object_flag(object, flags::ERROR);
    cx.heap.roots().push(Value::object(object));
    let names = cx.realm.names;
    let hidden = PropertyFlags::data(true, false, true);
    if !message.is_undefined() {
        let message = ops::to_string(cx, message)?;
        cx.heap.roots().push(message);
        cx.heap
            .add_property(object, Names::key(names.message), hidden, message)
            .map_err(|error| vm_error::heap_error(cx, error))?;
    }
    if let Some(options) = options.as_object()
        && internal::has_property(cx, options, Names::key(names.cause))?
    {
        let cause = internal::get_property(cx, options, Names::key(names.cause))?;
        cx.heap.roots().push(cause);
        cx.heap
            .add_property(object, Names::key(names.cause), hidden, cause)
            .map_err(|error| vm_error::heap_error(cx, error))?;
    }
    Ok(object)
}

/// The backtrace of a constructed error, leaving out the constructor.
fn add_stack(cx: &mut Cx<'_>, object: ObjectId) -> Result<Value, Throw> {
    vm_error::add_stack(cx, object, true).map_err(|error| vm_error::heap_error(cx, error))?;
    Ok(Value::object(object))
}

fn native_error(cx: &mut Cx<'_>, site: CallSite, kind: ErrorKind) -> Result<Value, Throw> {
    let (message, options) = (site.arg(cx, 0), site.arg(cx, 1));
    let object = construct(cx, &site, kind, message, options)?;
    add_stack(cx, object)
}

macro_rules! constructors {
    ($($name:ident => $kind:ident;)*) => {
        $(
            pub(super) fn $name(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
                native_error(cx, site, ErrorKind::$kind)
            }
        )*
    };
}

constructors! {
    error => Error;
    eval_error => Eval;
    range_error => Range;
    reference_error => Reference;
    syntax_error => Syntax;
    type_error => Type;
    internal_error => Internal;
    uri_error => Uri;
}

/// `AggregateError(errors, message, options)`.
pub(super) fn aggregate_error(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let (errors, message, options) = (site.arg(cx, 0), site.arg(cx, 1), site.arg(cx, 2));
    let object = construct(cx, &site, ErrorKind::Aggregate, message, options)?;
    let list = iter::collect(cx, errors)?;
    let array = internal::array_from_list(cx, &list)?;
    let key = Names::key(cx.realm.names.errors);
    cx.heap
        .add_property(
            object,
            key,
            PropertyFlags::data(true, false, true),
            Value::object(array),
        )
        .map_err(|error| vm_error::heap_error(cx, error))?;
    add_stack(cx, object)
}

/// `SuppressedError(error, suppressed, message)`.
pub(super) fn suppressed_error(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let (error, suppressed, message) = (site.arg(cx, 0), site.arg(cx, 1), site.arg(cx, 2));
    let object = construct(cx, &site, ErrorKind::Suppressed, message, Value::UNDEFINED)?;
    vm_error::add_suppressed(cx, object, error, suppressed)?;
    add_stack(cx, object)
}

/// `Error.prototype.toString`.
pub(super) fn to_string(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let this = site.this(cx);
    let Some(object) = this.as_object() else {
        return Err(vm_error::type_error(cx, "not an object"));
    };
    ops::error_text(cx, object)
}

/// `Error.isError(value)`: whether it is an error object (a proxy is not).
pub(super) fn is_error(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let value = site.arg(cx, 0);
    Ok(Value::bool(value.as_object().is_some_and(|object| {
        cx.heap.header(object).has(flags::ERROR)
    })))
}

/// `get Error.prototype.stack`: the backtrace of an error object, `undefined`
/// for any other object.
pub(super) fn stack_get(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let Some(object) = site.this(cx).as_object() else {
        return Err(vm_error::type_error(cx, "not an object"));
    };
    if !cx.heap.header(object).has(flags::ERROR) {
        return Ok(Value::UNDEFINED);
    }
    let trace = vm_error::captured_stack(cx.heap, cx.realm, object).unwrap_or(cx.realm.names.empty);
    let Some(header) = vm_error::captured_header(cx.heap, cx.realm, object) else {
        return Ok(Value::string(trace));
    };
    let header = ops::units(cx.heap, header);
    let text = vm_error::joined_stack(header, cx.heap.string(trace).repr().units());
    ops::alloc_units(cx, &text)
}

/// `set Error.prototype.stack`: `SetterThatIgnoresPrototypeProperties`, for a
/// string only.
pub(super) fn stack_set(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let Some(object) = site.this(cx).as_object() else {
        return Err(vm_error::type_error(cx, "not an object"));
    };
    let value = site.arg(cx, 0);
    if value.as_string().is_none() {
        return Err(vm_error::type_error(cx, "not a string"));
    }
    if object == cx.realm.intrinsic(Intrinsic::ErrorPrototype) {
        return Err(vm_error::type_error(cx, "'stack' is read-only"));
    }
    let key = Names::key(cx.realm.names.stack);
    if internal::get_own_property(cx, object, key)?.is_none() {
        internal::create_data_property_or_throw(cx, object, key, value)?;
    } else {
        internal::put(cx, object, key, value, true)?;
    }
    Ok(Value::UNDEFINED)
}

/// `Error.captureStackTrace(object, constructorOpt)`, as V8 has it: gives
/// `object` an own `stack` of the running frames, those from the innermost
/// activation of `constructorOpt` inwards left out.
pub(super) fn capture_stack_trace(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let (target, below) = (site.arg(cx, 0), site.arg(cx, 1));
    let Some(object) = target.as_object() else {
        return Err(vm_error::type_error(cx, "not an object"));
    };
    let below = below.as_object().filter(|_| cx.heap.is_callable(below));
    let trace = vm_error::backtrace(cx, true, None, 0, below);
    let header = vm_error::stack_header(cx, object);
    // The printer leaves the header out of an error's own `stack`.
    if cx.heap.header(object).has(flags::ERROR) {
        vm_error::set_stack_header(cx, object, &header)
            .map_err(|error| vm_error::heap_error(cx, error))?;
    }
    let text = vm_error::joined_stack(header, trace.text.encode_utf16());
    let text = ops::alloc_units(cx, &text)?;
    cx.heap.roots().push(text);
    let descriptor = Descriptor::data(text, true, false, true);
    let key = Names::key(cx.realm.names.stack);
    internal::define_property_or_throw(cx, object, key, &descriptor)?;
    Ok(Value::UNDEFINED)
}
