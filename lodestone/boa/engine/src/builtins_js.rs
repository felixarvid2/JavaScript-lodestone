//! Typed views of builtin objects.

use boa_gc::{Finalize, Trace, Tracer};
use oxide_core::heap::buffer::ElementKind;
use oxide_core::{Intrinsic, ObjectClass, Value};

use crate::builtins::promise::{Promise, PromiseState};
use crate::native_function::{NativeFunction, NativeFunctionPointer, function_object};
use crate::object::FunctionRecipe;
use crate::property::PropertyKey;
use crate::{Context, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue, js_string};

macro_rules! views {
    ($($(#[$doc:meta])* $name:ident, $what:literal: |$object:ident| $test:expr;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name(JsObject);

        impl $name {
            pub fn from_object($object: JsObject) -> JsResult<Self> {
                if $test {
                    Ok($name($object))
                } else {
                    Err(JsNativeError::typ().with_message(concat!("object is not ", $what)).into())
                }
            }
        }

        views!(@common $name);
    )*};
    (@common $name:ident) => {
        impl std::ops::Deref for $name {
            type Target = JsObject;

            fn deref(&self) -> &JsObject {
                &self.0
            }
        }

        impl From<$name> for JsObject {
            fn from(view: $name) -> Self {
                view.0
            }
        }

        impl From<$name> for JsValue {
            fn from(view: $name) -> Self {
                view.0.into()
            }
        }

        impl From<&$name> for JsValue {
            fn from(view: &$name) -> Self {
                view.0.clone().into()
            }
        }

        impl Finalize for $name {}

        impl Trace for $name {
            fn trace(&self, tracer: &mut Tracer<'_, '_>) {
                self.0.trace(tracer);
            }

            fn run_finalizer(&self) {}
        }
    };
}

views! {
    /// An array.
    JsArray, "an Array": |object| object.is_array();
    /// A promise.
    JsPromise, "a Promise": |object| object.class() == ObjectClass::Promise;
    /// An `ArrayBuffer`.
    JsArrayBuffer, "an ArrayBuffer": |object| object.class() == ObjectClass::ArrayBuffer;
    /// A `DataView`.
    JsDataView, "a DataView": |object| object.class() == ObjectClass::DataView;
    /// Any typed array.
    JsTypedArray, "a TypedArray":
        |object| matches!(object.class(), ObjectClass::TypedArray(_));
    JsUint8Array, "a Uint8Array":
        |object| object.class() == ObjectClass::TypedArray(ElementKind::Uint8);
    JsUint8ClampedArray, "a Uint8ClampedArray":
        |object| object.class() == ObjectClass::TypedArray(ElementKind::Uint8Clamped);
    /// A `WeakMap`.
    JsWeakMap, "a WeakMap": |object| object.class() == ObjectClass::WeakMap;
    /// A proxy.
    JsProxy, "a Proxy": |object| object.class() == ObjectClass::Proxy;
}

/// A function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsFunction(JsObject);

views!(@common JsFunction);

impl JsFunction {
    pub fn from_object(object: JsObject) -> Option<Self> {
        object.is_callable().then_some(JsFunction(object))
    }

    pub(crate) fn from_native(recipe: FunctionRecipe) -> Self {
        JsFunction(JsObject::from_function(recipe))
    }
}

/// Runs `make`, and answers the heap's out-of-memory error object when the
/// heap is full: Boa's signature has no error, and the next operation of the
/// script reports the full heap.
fn or_full(context: &mut Context<'_>, made: JsResult<JsObject>) -> JsObject {
    made.unwrap_or_else(|_| context.intrinsic(Intrinsic::OutOfMemoryError))
}

impl JsArray {
    pub fn new(context: &mut Context<'_>) -> JsResult<Self> {
        Self::make(&[], context).map(JsArray)
    }

    fn make(values: &[JsValue], context: &mut Context<'_>) -> JsResult<JsObject> {
        context.op(|context| {
            let values = context.lower_all(values)?;
            let array = context.cx().new_array_from(&values);
            context.lift_object_result(array)
        })
    }

    pub fn from_iter<I: IntoIterator<Item = JsValue>>(
        elements: I,
        context: &mut Context<'_>,
    ) -> Self {
        let values: Vec<JsValue> = elements.into_iter().collect();
        let made = Self::make(&values, context);
        JsArray(or_full(context, made))
    }

    pub fn length(&self, context: &mut Context<'_>) -> JsResult<u64> {
        self.length_of_array_like(context)
    }

    pub fn is_empty(&self, context: &mut Context<'_>) -> JsResult<bool> {
        Ok(self.length(context)? == 0)
    }

    pub fn push<T: Into<JsValue>>(&self, value: T, context: &mut Context<'_>) -> JsResult<JsValue> {
        let length = self.length(context)?;
        self.create_data_property_or_throw(length, value, context)?;
        Ok((length + 1).into())
    }

    /// Element `index`, counted from the end when negative.
    pub fn at<T: Into<i64>>(&self, index: T, context: &mut Context<'_>) -> JsResult<JsValue> {
        let index = index.into();
        let index = if index < 0 {
            self.length(context)?.cast_signed() + index
        } else {
            index
        };
        if index < 0 {
            return Ok(JsValue::undefined());
        }
        self.get(index, context)
    }
}

/// The `resolve` and `reject` of a promise.
#[derive(Clone, Debug, Trace, Finalize)]
pub struct ResolvingFunctions {
    pub resolve: JsFunction,
    pub reject: JsFunction,
}

impl JsPromise {
    pub fn new_pending(context: &mut Context<'_>) -> (Self, ResolvingFunctions) {
        let made = context.op(|context| {
            let made = context.cx().new_promise_capability();
            let (promise, resolve, reject) = made.map_err(|thrown| context.thrown(thrown))?;
            Ok((
                context.lift_object(promise),
                context.lift_object(resolve),
                context.lift_object(reject),
            ))
        });
        match made {
            Ok((promise, resolve, reject)) => (
                JsPromise(promise),
                ResolvingFunctions {
                    resolve: JsFunction(resolve),
                    reject: JsFunction(reject),
                },
            ),
            // A full heap: a promise nobody can settle.
            Err(_) => {
                let nothing =
                    |_: &JsValue, _: &[JsValue], _: &mut Context<'_>| Ok(JsValue::undefined());
                let nothing = JsFunction(function_object(
                    NativeFunction::from_copy_closure(nothing),
                    JsString::default(),
                    0,
                    false,
                ));
                let promise = context.intrinsic(Intrinsic::OutOfMemoryError);
                (
                    JsPromise(promise),
                    ResolvingFunctions {
                        resolve: nothing.clone(),
                        reject: nothing,
                    },
                )
            }
        }
    }

    pub fn resolve<V: Into<JsValue>>(value: V, context: &mut Context<'_>) -> JsResult<Self> {
        let (promise, functions) = Self::new_pending(context);
        functions
            .resolve
            .call(&JsValue::undefined(), &[value.into()], context)?;
        Ok(promise)
    }

    pub fn reject<E: Into<JsError>>(error: E, context: &mut Context<'_>) -> JsResult<Self> {
        let (promise, functions) = Self::new_pending(context);
        let error = error.into().into_opaque(context)?;
        functions
            .reject
            .call(&JsValue::undefined(), &[error], context)?;
        Ok(promise)
    }

    pub fn state(&self, context: &mut Context<'_>) -> PromiseState {
        let Ok(promise) = context.object(&self.0) else {
            return PromiseState::Pending;
        };
        match context.cx().promise_state(Value::object(promise)) {
            Some((1, value)) => PromiseState::Fulfilled(context.lift(value)),
            Some((2, value)) => PromiseState::Rejected(context.lift(value)),
            _ => PromiseState::Pending,
        }
    }

    /// The promise with its class as its type.
    pub fn typed(&self) -> JsObject<Promise> {
        self.0.clone().downcast().expect("a promise")
    }

    /// `promise.then(on_fulfilled, on_rejected)`.
    pub fn then(
        &self,
        on_fulfilled: Option<JsFunction>,
        on_rejected: Option<JsFunction>,
        context: &mut Context<'_>,
    ) -> JsResult<Self> {
        context.op(|context| {
            let promise = context.object(&self.0)?;
            let mut lower = |function: Option<JsFunction>| match function {
                Some(function) => context.lower(&function.into()),
                None => Ok(Value::UNDEFINED),
            };
            let (on_fulfilled, on_rejected) = (lower(on_fulfilled)?, lower(on_rejected)?);
            let derived = context
                .cx()
                .promise_then(promise, on_fulfilled, on_rejected);
            context.lift_object_result(derived).map(JsPromise)
        })
    }

    pub fn catch(&self, on_rejected: JsFunction, context: &mut Context<'_>) -> JsResult<Self> {
        self.then(None, Some(on_rejected), context)
    }
}

impl JsArrayBuffer {
    pub fn new(byte_length: usize, context: &mut Context<'_>) -> JsResult<Self> {
        let made = context.cx().new_array_buffer(byte_length);
        context.lift_object_result(made).map(JsArrayBuffer)
    }

    /// A buffer over bytes that stay the host's. Script cannot detach it.
    pub fn held(bytes: Vec<u8>, context: &mut Context<'_>) -> JsResult<Self> {
        let made = context.cx().new_held_array_buffer(bytes);
        context.lift_object_result(made).map(JsArrayBuffer)
    }

    /// Exchanges the bytes of a held buffer. As many must be back before
    /// script runs. False if this is no held buffer of the context.
    pub fn exchange(&self, bytes: &mut Vec<u8>, context: &mut Context<'_>) -> bool {
        let Ok(buffer) = context.object(&self.0) else {
            return false;
        };
        context.cx().exchange_array_buffer(buffer, bytes)
    }

    /// Detaches a held buffer, with what it still holds.
    pub fn reclaim(&self, context: &mut Context<'_>) {
        if let Ok(buffer) = context.object(&self.0) {
            context.cx().reclaim_array_buffer(buffer);
        }
    }

    pub fn from_bytes(bytes: &[u8], context: &mut Context<'_>) -> JsResult<Self> {
        let buffer = Self::new(bytes.len(), context)?;
        buffer.write(0, bytes, context)?;
        Ok(buffer)
    }

    pub fn write(&self, offset: usize, bytes: &[u8], context: &mut Context<'_>) -> JsResult<()> {
        let buffer = context.object(&self.0)?;
        let written = context.cx().array_buffer_write(buffer, offset, bytes);
        written.map_err(|thrown| context.thrown(thrown))
    }

    pub fn byte_length(&self, context: &mut Context<'_>) -> usize {
        context
            .object(&self.0)
            .ok()
            .and_then(|buffer| context.cx().array_buffer_len(buffer))
            .unwrap_or(0)
    }

    /// The bytes; `None` once detached.
    pub fn to_vec(&self, context: &mut Context<'_>) -> Option<Vec<u8>> {
        let buffer = context.object(&self.0).ok()?;
        let cx = context.cx();
        cx.array_buffer_bytes(buffer).map(<[u8]>::to_vec)
    }

    /// `len` bytes from `offset`; `None` once detached and past the end.
    pub fn read(&self, offset: usize, len: usize, context: &mut Context<'_>) -> Option<Vec<u8>> {
        let buffer = context.object(&self.0).ok()?;
        let cx = context.cx();
        let bytes = cx.array_buffer_bytes(buffer)?;
        Some(bytes.get(offset..offset.checked_add(len)?)?.to_vec())
    }

    pub fn is_detached(&self, context: &mut Context<'_>) -> bool {
        let Ok(buffer) = context.object(&self.0) else {
            return true;
        };
        context.cx().array_buffer_bytes(buffer).is_none()
    }

    pub fn detach(&self, context: &mut Context<'_>) -> JsResult<()> {
        let buffer = context.object(&self.0)?;
        let detached = context.cx().detach_array_buffer(Value::object(buffer));
        detached.map_err(|thrown| context.thrown(thrown))
    }
}

/// The element type of a typed array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedArrayKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    BigInt64,
    BigUint64,
    Float16,
    Float32,
    Float64,
}

impl JsTypedArray {
    pub fn kind(&self) -> Option<TypedArrayKind> {
        let ObjectClass::TypedArray(kind) = self.class() else {
            return None;
        };
        Some(match kind {
            ElementKind::Int8 => TypedArrayKind::Int8,
            ElementKind::Uint8 => TypedArrayKind::Uint8,
            ElementKind::Uint8Clamped => TypedArrayKind::Uint8Clamped,
            ElementKind::Int16 => TypedArrayKind::Int16,
            ElementKind::Uint16 => TypedArrayKind::Uint16,
            ElementKind::Int32 => TypedArrayKind::Int32,
            ElementKind::Uint32 => TypedArrayKind::Uint32,
            ElementKind::BigInt64 => TypedArrayKind::BigInt64,
            ElementKind::BigUint64 => TypedArrayKind::BigUint64,
            ElementKind::Float16 => TypedArrayKind::Float16,
            ElementKind::Float32 => TypedArrayKind::Float32,
            ElementKind::Float64 => TypedArrayKind::Float64,
        })
    }

    /// The buffer, the offset in it and the length in elements.
    fn view(&self, context: &mut Context<'_>) -> JsResult<(JsObject, usize, usize)> {
        let array = context.object(&self.0)?;
        let cx = context.cx();
        let (kind, buffer, offset, length) = cx
            .typed_array_view(array)
            .ok_or_else(|| JsNativeError::typ().with_message("not a typed array"))?;
        let length = length.unwrap_or_else(|| {
            let bytes = cx.array_buffer_len(buffer).unwrap_or(0);
            bytes.saturating_sub(offset) / kind.size()
        });
        Ok((context.lift_object(buffer), offset, length))
    }

    pub fn length(&self, context: &mut Context<'_>) -> JsResult<usize> {
        Ok(self.view(context)?.2)
    }

    pub fn buffer(&self, context: &mut Context<'_>) -> JsResult<JsValue> {
        Ok(self.view(context)?.0.into())
    }

    pub fn byte_offset(&self, context: &mut Context<'_>) -> JsResult<usize> {
        Ok(self.view(context)?.1)
    }

    pub fn byte_length(&self, context: &mut Context<'_>) -> JsResult<usize> {
        let ObjectClass::TypedArray(kind) = self.class() else {
            return Ok(0);
        };
        Ok(self.view(context)?.2 * kind.size())
    }
}

impl From<JsUint8Array> for JsTypedArray {
    fn from(array: JsUint8Array) -> Self {
        JsTypedArray(array.0)
    }
}

/// A typed array of `kind` over all of `buffer`.
fn typed_array(
    constructor: Intrinsic,
    buffer: JsObject,
    context: &mut Context<'_>,
) -> JsResult<JsObject> {
    context
        .intrinsic(constructor)
        .construct(&[buffer.into()], None, context)
}

macro_rules! byte_arrays {
    ($($name:ident $constructor:ident;)*) => {$(
        impl $name {
            pub fn from_array_buffer(
                buffer: JsArrayBuffer,
                context: &mut Context<'_>,
            ) -> JsResult<Self> {
                typed_array(Intrinsic::$constructor, buffer.into(), context).map($name)
            }

            pub fn from_iter<I: IntoIterator<Item = u8>>(
                elements: I,
                context: &mut Context<'_>,
            ) -> JsResult<Self> {
                let bytes: Vec<u8> = elements.into_iter().collect();
                let buffer = JsArrayBuffer::from_bytes(&bytes, context)?;
                Self::from_array_buffer(buffer, context)
            }

            pub fn length(&self, context: &mut Context<'_>) -> JsResult<usize> {
                JsTypedArray(self.0.clone()).length(context)
            }

            pub fn byte_length(&self, context: &mut Context<'_>) -> JsResult<usize> {
                self.length(context)
            }

            pub fn buffer(&self, context: &mut Context<'_>) -> JsResult<JsValue> {
                JsTypedArray(self.0.clone()).buffer(context)
            }

            pub fn byte_offset(&self, context: &mut Context<'_>) -> JsResult<usize> {
                JsTypedArray(self.0.clone()).byte_offset(context)
            }

            pub fn to_vec(&self, context: &mut Context<'_>) -> JsResult<Vec<u8>> {
                let (buffer, offset, length) = JsTypedArray(self.0.clone()).view(context)?;
                let mut bytes = vec![0; length];
                let buffer = context.object(&buffer)?;
                let read = context.cx().array_buffer_read(buffer, offset, &mut bytes);
                read.map_err(|thrown| context.thrown(thrown))?;
                Ok(bytes)
            }
        }
    )*};
}

byte_arrays! {
    JsUint8Array Uint8Array;
    JsUint8ClampedArray Uint8ClampedArray;
}

impl JsDataView {
    fn read(&self, name: &'static str, context: &mut Context<'_>) -> JsResult<JsValue> {
        self.get(JsString::from_static(name), context)
    }

    pub fn buffer(&self, context: &mut Context<'_>) -> JsResult<JsValue> {
        self.read("buffer", context)
    }

    pub fn byte_length(&self, context: &mut Context<'_>) -> JsResult<u64> {
        self.read("byteLength", context)?.to_length(context)
    }

    pub fn byte_offset(&self, context: &mut Context<'_>) -> JsResult<u64> {
        self.read("byteOffset", context)?.to_length(context)
    }
}

impl JsWeakMap {
    pub fn new(context: &mut Context<'_>) -> Self {
        let constructor = context.state.objects().weak_map.clone();
        let made = constructor.construct(&[], None, context);
        JsWeakMap(or_full(context, made))
    }

    fn invoke(
        &self,
        method: usize,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        // The page may have replaced the prototype's.
        let method = context.state.objects().weak_map_methods[method].clone();
        method.call(&self.0.clone().into(), args, context)
    }

    pub fn get(&self, key: &JsObject, context: &mut Context<'_>) -> JsResult<JsValue> {
        self.invoke(0, &[key.clone().into()], context)
    }

    pub fn set(
        &self,
        key: &JsObject,
        value: JsValue,
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        self.invoke(1, &[key.clone().into(), value], context)
    }

    pub fn has(&self, key: &JsObject, context: &mut Context<'_>) -> JsResult<bool> {
        Ok(self.invoke(2, &[key.clone().into()], context)?.to_boolean())
    }

    pub fn delete(&self, key: &JsObject, context: &mut Context<'_>) -> JsResult<bool> {
        Ok(self.invoke(3, &[key.clone().into()], context)?.to_boolean())
    }
}

/// Builds a proxy whose traps are Rust functions.
pub struct JsProxyBuilder {
    target: JsObject,
    traps: Vec<(&'static str, usize, NativeFunctionPointer)>,
}

macro_rules! traps {
    ($($method:ident $name:literal $length:literal;)*) => {$(
        pub fn $method(mut self, trap: NativeFunctionPointer) -> Self {
            self.traps.push(($name, $length, trap));
            self
        }
    )*};
}

impl JsProxyBuilder {
    pub fn new(target: JsObject) -> Self {
        JsProxyBuilder {
            target,
            traps: Vec::new(),
        }
    }

    traps! {
        apply "apply" 3;
        construct "construct" 3;
        define_property "defineProperty" 3;
        delete_property "deleteProperty" 2;
        get "get" 3;
        get_own_property_descriptor "getOwnPropertyDescriptor" 2;
        get_prototype_of "getPrototypeOf" 1;
        has "has" 2;
        is_extensible "isExtensible" 1;
        own_keys "ownKeys" 1;
        prevent_extensions "preventExtensions" 1;
        set "set" 4;
        set_prototype_of "setPrototypeOf" 2;
    }

    pub fn build(self, context: &mut Context<'_>) -> JsResult<JsProxy> {
        let handler = JsObject::with_object_proto(context.intrinsics());
        for (name, length, trap) in self.traps {
            let function = function_object(
                NativeFunction::from_fn_ptr(trap),
                JsString::from_static(name),
                length,
                false,
            );
            let key: PropertyKey = js_string!(JsString::from_static(name)).into();
            handler.create_data_property_or_throw(key, function, context)?;
        }
        let constructor = context.intrinsic(Intrinsic::Proxy);
        constructor
            .construct(&[self.target.into(), handler.into()], None, context)
            .map(JsProxy)
    }
}

impl JsProxy {
    pub fn builder(target: JsObject) -> JsProxyBuilder {
        JsProxyBuilder::new(target)
    }
}
