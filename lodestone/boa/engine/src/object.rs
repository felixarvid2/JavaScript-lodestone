//! Objects: handles to heap objects, and host data.
//!
//! Boa makes objects without a context; the engine cannot. An object made
//! that way is [`Lazy`]: it gets its heap object the first time a context
//! sees it. All clones share it, and it carries its data from the start.

use std::any::Any;
use std::cell::{BorrowError, BorrowMutError, OnceCell, Ref, RefCell, RefMut};
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use boa_gc::{Finalize, Trace, Tracer, Visits};
use oxide_core::heap::host::HostTracer;
use oxide_core::{ObjectClass, ObjectId, Rooted};

use crate::builtins_js::JsFunction;
use crate::intrinsics::Intrinsics;
use crate::native_function::NativeFunction;
use crate::property::{PropertyDescriptor, PropertyKey};
use crate::{Context, JsNativeError, JsResult, JsString, JsValue, js_string};

pub use crate::builders::{
    ConstructorBuilder, FunctionBinding, FunctionObjectBuilder, ObjectInitializer,
    StandardConstructor,
};
pub use crate::builtins_js as builtins;

/// Rust data a host object can hold.
pub trait JsData {
    /// The engine's class a marker type stands for, as `Promise` does.
    fn class() -> Option<ObjectClass>
    where
        Self: Sized,
    {
        None
    }
}

/// Data the collector can see through, for a host object.
pub trait NativeObject: Trace + Any {}

impl<T: Trace + JsData + 'static> NativeObject for T {}

impl JsData for () {}

/// The data of an object whose type is not known.
#[derive(Debug)]
pub enum ErasedObjectData {}

/// The data of an ordinary object.
#[derive(Debug, Default, Clone, Copy, boa_gc::Trace, boa_gc::Finalize)]
pub struct OrdinaryObject;

impl JsData for OrdinaryObject {
    fn class() -> Option<ObjectClass> {
        Some(ObjectClass::Ordinary)
    }
}

/// An object's prototype.
pub type JsPrototype = Option<JsObject>;

/// A host object's data.
pub struct Object<T: Trace> {
    data: T,
}

impl<T: Trace> Object<T> {
    pub fn data(&self) -> &T {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut T {
        &mut self.data
    }
}

impl<T: Trace> Drop for Object<T> {
    fn drop(&mut self) {
        self.data.run_finalizer();
    }
}

/// Where a host object's data live: empty once the collector found the
/// object dead while other dead data still held it, or the context is gone.
struct HostCell<T: Trace>(RefCell<Option<Object<T>>>);

/// The [`TraceFn`](oxide_core::heap::host::TraceFn) of a [`HostCell`].
fn trace_host<T: Trace + 'static>(data: &dyn Any, tracer: &mut HostTracer<'_>) {
    let Some(cell) = data.downcast_ref::<HostCell<T>>() else {
        return;
    };
    if tracer.unlinks() {
        let dead = cell
            .0
            .try_borrow_mut()
            .ok()
            .and_then(|mut cell| cell.take());
        drop(dead);
    } else if let Ok(cell) = cell.0.try_borrow()
        && let Some(object) = &*cell
    {
        object.data.trace(&mut Tracer::new(tracer));
    }
}

type HostTrace = fn(&dyn Any, &mut HostTracer<'_>);

/// An object of the heap, with what can be asked of it without a context.
#[derive(Clone)]
struct Live {
    root: Rooted,
    data: Option<Rc<dyn Any>>,
    class: ObjectClass,
    callable: bool,
    constructor: bool,
}

/// How to make a [`Lazy`] object.
enum Recipe {
    Host {
        prototype: JsPrototype,
        data: Rc<dyn Any>,
        trace: HostTrace,
    },
    Ordinary {
        prototype: LazyPrototype,
    },
    Function(FunctionRecipe),
}

enum LazyPrototype {
    Null,
    Object,
}

/// A native function's properties.
pub(crate) struct FunctionRecipe {
    pub function: NativeFunction,
    pub name: JsString,
    pub length: usize,
    pub constructor: bool,
}

struct Lazy {
    recipe: Recipe,
    live: OnceCell<Rooted>,
    visits: Visits,
}

#[derive(Clone)]
enum Repr {
    Live(Live),
    Lazy(Rc<Lazy>),
}

/// A JavaScript object. It keeps the object alive, except inside data the
/// collector traces.
pub struct JsObject<T: 'static = ErasedObjectData> {
    repr: Repr,
    data: PhantomData<fn() -> T>,
}

impl<T> Clone for JsObject<T> {
    fn clone(&self) -> Self {
        JsObject {
            repr: self.repr.clone(),
            data: PhantomData,
        }
    }
}

impl<T> PartialEq for JsObject<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self.root(), other.root()) {
            (Some(a), Some(b)) => a.value() == b.value() && a.same_heap(b),
            (None, None) => match (&self.repr, &other.repr) {
                (Repr::Lazy(a), Repr::Lazy(b)) => Rc::ptr_eq(a, b),
                _ => false,
            },
            _ => false,
        }
    }
}

impl<T> Eq for JsObject<T> {}

/// An object made without a context hashes differently once the engine has
/// seen it: only use objects that came from the engine as keys.
impl<T> std::hash::Hash for JsObject<T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.root().map(|root| root.value().bits()).hash(state);
    }
}

impl<T> fmt::Debug for JsObject<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JsObject({:?})", self.class())
    }
}

impl<T> Finalize for JsObject<T> {}

impl<T> Trace for JsObject<T> {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        let trace_root = |root: &Rooted, tracer: &mut Tracer<'_, '_>| {
            tracer.host().rooted(root);
        };
        match &self.repr {
            Repr::Live(live) => {
                trace_root(&live.root, tracer);
                if live.data.is_some() && live.root.belongs_to(tracer.host().handles()) {
                    // `data` is an owner of the datum too.
                    if let Some(object) = live.root.value().as_object() {
                        tracer.host().datum(object);
                    }
                }
            }
            Repr::Lazy(lazy) => {
                if !lazy.visits.enter(tracer, Rc::strong_count(lazy)) {
                    return;
                }
                if let Some(root) = lazy.live.get() {
                    trace_root(root, tracer);
                    if let Recipe::Host { .. } = lazy.recipe
                        && root.belongs_to(tracer.host().handles())
                        && let Some(object) = root.value().as_object()
                    {
                        tracer.host().datum(object);
                    }
                }
                if let Recipe::Host {
                    prototype: Some(prototype),
                    ..
                } = &lazy.recipe
                {
                    prototype.trace(tracer);
                }
            }
        }
    }

    fn run_finalizer(&self) {}
}

impl<T> JsObject<T> {
    pub(crate) fn cast<U>(self) -> JsObject<U> {
        JsObject {
            repr: self.repr,
            data: PhantomData,
        }
    }

    /// The object without its data's type.
    pub fn upcast(self) -> JsObject {
        self.cast()
    }

    /// The value of the object in `heap`, if it has one there.
    pub(crate) fn value_in(&self, heap: &oxide_core::heap::Heap) -> Option<oxide_core::Value> {
        let root = self.root()?;
        (root.belongs_to(heap.handles())).then(|| root.value())
    }

    /// Its handle, once it has a heap object.
    fn root(&self) -> Option<&Rooted> {
        match &self.repr {
            Repr::Live(live) => Some(&live.root),
            Repr::Lazy(lazy) => lazy.live.get(),
        }
    }

    /// Whether script left something on this host object that a new one with
    /// the same data would lack: a property, another prototype, a place in a
    /// weak collection.
    pub fn is_changed(&self, tracer: &mut Tracer<'_, '_>) -> bool {
        self.root().is_some_and(|root| tracer.host().changed(root))
    }

    /// Keeps the object alive along with the data being traced, which lead to
    /// it but do not own it.
    pub fn reach(&self, tracer: &mut Tracer<'_, '_>) {
        if let Some(root) = self.root() {
            tracer.host().reaches(root);
        }
    }

    pub(crate) fn class(&self) -> ObjectClass {
        match &self.repr {
            Repr::Live(live) => live.class,
            Repr::Lazy(lazy) => match lazy.recipe {
                Recipe::Host { .. } => ObjectClass::Host,
                Recipe::Ordinary { .. } => ObjectClass::Ordinary,
                Recipe::Function(_) => ObjectClass::NativeFunction,
            },
        }
    }

    fn host_data(&self) -> Option<&Rc<dyn Any>> {
        match &self.repr {
            Repr::Live(live) => live.data.as_ref(),
            Repr::Lazy(lazy) => match &lazy.recipe {
                Recipe::Host { data, .. } => Some(data),
                _ => None,
            },
        }
    }

    pub fn is_callable(&self) -> bool {
        match &self.repr {
            Repr::Live(live) => live.callable,
            Repr::Lazy(lazy) => matches!(lazy.recipe, Recipe::Function(_)),
        }
    }

    pub fn is_constructor(&self) -> bool {
        match &self.repr {
            Repr::Live(live) => live.constructor,
            Repr::Lazy(lazy) => match &lazy.recipe {
                Recipe::Function(recipe) => recipe.constructor,
                _ => false,
            },
        }
    }

    pub fn is_array(&self) -> bool {
        self.class() == ObjectClass::Array
    }

    /// Whether this is a plain object.
    pub fn is_ordinary(&self) -> bool {
        self.class() == ObjectClass::Ordinary
    }

    pub fn is<U: NativeObject + JsData>(&self) -> bool {
        match U::class() {
            Some(class) => self.class() == class,
            None => self
                .host_data()
                .is_some_and(|data| data.is::<HostCell<U>>()),
        }
    }

    pub fn equals(a: &Self, b: &Self) -> bool {
        a == b
    }

    fn cell<U: Trace + 'static>(&self) -> Option<&HostCell<U>> {
        (**self.host_data()?).downcast_ref()
    }

    /// The host data, if they are a `U` and not borrowed mutably.
    pub fn downcast_ref<U: NativeObject + JsData>(&self) -> Option<Ref<'_, U>> {
        let cell = self.cell::<U>()?.0.try_borrow().ok()?;
        Ref::filter_map(cell, |object| object.as_ref().map(Object::data)).ok()
    }

    pub fn downcast_mut<U: NativeObject + JsData>(&self) -> Option<RefMut<'_, U>> {
        let cell = self.cell::<U>()?.0.try_borrow_mut().ok()?;
        RefMut::filter_map(cell, |object| object.as_mut().map(Object::data_mut)).ok()
    }

    pub fn downcast<U: NativeObject + JsData>(self) -> Result<JsObject<U>, Self> {
        if self.is::<U>() {
            Ok(self.cast())
        } else {
            Err(self)
        }
    }
}

impl<T: NativeObject + JsData> JsObject<T> {
    /// The host data.
    ///
    /// # Panics
    ///
    /// Panics when they are borrowed mutably, or `T` is one of the engine's
    /// own classes.
    pub fn borrow(&self) -> Ref<'_, Object<T>> {
        self.try_borrow().expect("host data")
    }

    /// # Panics
    ///
    /// Panics when they are borrowed, or `T` is one of the engine's own
    /// classes.
    pub fn borrow_mut(&self) -> RefMut<'_, Object<T>> {
        self.try_borrow_mut().expect("host data")
    }

    pub fn try_borrow(&self) -> Result<Ref<'_, Object<T>>, BorrowError> {
        let cell = self.cell::<T>().expect("host data").0.try_borrow()?;
        Ok(Ref::map(cell, |object| {
            object.as_ref().expect("live host data")
        }))
    }

    pub fn try_borrow_mut(&self) -> Result<RefMut<'_, Object<T>>, BorrowMutError> {
        let cell = self.cell::<T>().expect("host data").0.try_borrow_mut()?;
        Ok(RefMut::map(cell, |object| {
            object.as_mut().expect("live host data")
        }))
    }
}

impl JsObject {
    pub(crate) fn lifted(heap: &oxide_core::heap::Heap, object: ObjectId) -> Self {
        let value = oxide_core::Value::object(object);
        let class = heap.object_class(object);
        JsObject {
            repr: Repr::Live(Live {
                root: heap.handles().root(value),
                data: (class == ObjectClass::Host)
                    .then(|| heap.host_data(object))
                    .flatten(),
                class,
                callable: heap.is_callable(value),
                constructor: heap.is_constructor(value),
            }),
            data: PhantomData,
        }
    }

    fn lazy(recipe: Recipe) -> Self {
        JsObject {
            repr: Repr::Lazy(Rc::new(Lazy {
                recipe,
                live: OnceCell::new(),
                visits: Visits::default(),
            })),
            data: PhantomData,
        }
    }

    pub(crate) fn from_function(recipe: FunctionRecipe) -> Self {
        Self::lazy(Recipe::Function(recipe))
    }

    /// An object of `prototype` that holds `data`.
    pub fn from_proto_and_data<U: NativeObject + JsData>(
        prototype: impl Into<Option<JsObject>>,
        data: U,
    ) -> Self {
        Self::lazy(Recipe::Host {
            prototype: prototype.into(),
            data: Rc::new(HostCell(RefCell::new(Some(Object { data })))),
            trace: trace_host::<U>,
        })
    }

    pub fn with_null_proto() -> Self {
        Self::lazy(Recipe::Ordinary {
            prototype: LazyPrototype::Null,
        })
    }

    pub fn with_object_proto(_: Intrinsics<'_>) -> Self {
        Self::lazy(Recipe::Ordinary {
            prototype: LazyPrototype::Object,
        })
    }

    pub fn is_extensible(&self, context: &mut Context<'_>) -> JsResult<bool> {
        let object = context.object(self)?;
        let result = context.cx().is_extensible(object);
        result.map_err(|thrown| context.thrown(thrown))
    }

    pub fn get<K: Into<PropertyKey>>(
        &self,
        key: K,
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let result = context
                .cx()
                .get(object, key, oxide_core::Value::object(object));
            context.lift_result(result)
        })
    }

    pub fn set<K: Into<PropertyKey>, V: Into<JsValue>>(
        &self,
        key: K,
        value: V,
        throw: bool,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let value = context.lower(&value.into())?;
            let result = context
                .cx()
                .set(object, key, value, oxide_core::Value::object(object));
            context.checked(result, throw, "cannot set property")
        })
    }

    /// `CreateDataProperty`.
    pub fn create_data_property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &self,
        key: K,
        value: V,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        let descriptor = PropertyDescriptor::builder()
            .value(value)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build();
        self.define(key.into(), descriptor, false, context)
    }

    pub fn create_data_property_or_throw<K: Into<PropertyKey>, V: Into<JsValue>>(
        &self,
        key: K,
        value: V,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        let descriptor = PropertyDescriptor::builder()
            .value(value)
            .writable(true)
            .enumerable(true)
            .configurable(true)
            .build();
        self.define(key.into(), descriptor, true, context)
    }

    pub fn define_property_or_throw<K: Into<PropertyKey>, P: Into<PropertyDescriptor>>(
        &self,
        key: K,
        descriptor: P,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        self.define(key.into(), descriptor.into(), true, context)
    }

    pub(crate) fn define(
        &self,
        key: PropertyKey,
        descriptor: PropertyDescriptor,
        throw: bool,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key)?;
            let descriptor = context.lower_descriptor(&descriptor)?;
            let result = context.cx().define_own_property(object, key, &descriptor);
            context.checked(result, throw, "cannot redefine property")
        })
    }

    /// Defines a property and ignores a refusal, as Boa's context-free
    /// `insert_property` does.
    pub(crate) fn insert(
        &self,
        key: impl Into<PropertyKey>,
        descriptor: impl Into<PropertyDescriptor>,
        context: &mut Context<'_>,
    ) {
        let _ = self.define(key.into(), descriptor.into(), false, context);
    }

    pub fn delete_property_or_throw<K: Into<PropertyKey>>(
        &self,
        key: K,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let result = context.cx().delete_property(object, key);
            context.checked(result, true, "cannot delete property")
        })
    }

    pub fn has_property<K: Into<PropertyKey>>(
        &self,
        key: K,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let result = context.cx().has_property(object, key);
            result.map_err(|thrown| context.thrown(thrown))
        })
    }

    pub fn has_own_property<K: Into<PropertyKey>>(
        &self,
        key: K,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let result = context.cx().has_own_property(object, key);
            result.map_err(|thrown| context.thrown(thrown))
        })
    }

    /// `[[GetOwnProperty]]`: a proxy's trap runs.
    pub fn get_own_property<K: Into<PropertyKey>>(
        &self,
        key: K,
        context: &mut Context<'_>,
    ) -> JsResult<Option<PropertyDescriptor>> {
        context.op(|context| {
            let object = context.object(self)?;
            let key = context.key(&key.into())?;
            let result = context.cx().get_own_property(object, key);
            let descriptor = result.map_err(|thrown| context.thrown(thrown))?;
            Ok(descriptor.map(|descriptor| context.lift_descriptor(&descriptor)))
        })
    }

    pub fn own_property_keys(&self, context: &mut Context<'_>) -> JsResult<Vec<PropertyKey>> {
        context.op(|context| {
            let object = context.object(self)?;
            let result = context.cx().own_property_keys(object);
            let keys = result.map_err(|thrown| context.thrown(thrown))?;
            Ok(keys.into_iter().map(|key| context.lift_key(key)).collect())
        })
    }

    /// The first `limit` indices of the object's elements. Sparse indices it
    /// keeps with its named properties are not among them.
    pub fn element_indices(
        &self,
        limit: usize,
        context: &mut Context<'_>,
    ) -> JsResult<Vec<PropertyKey>> {
        let object = context.object(self)?;
        let indices = context.cx().element_indices(object, limit);
        Ok(indices.into_iter().map(PropertyKey::from).collect())
    }

    /// `[[GetPrototypeOf]]`.
    pub fn get_prototype_of(&self, context: &mut Context<'_>) -> JsResult<JsPrototype> {
        let object = context.object(self)?;
        let result = context.cx().get_prototype_of(object);
        let prototype = result.map_err(|thrown| context.thrown(thrown))?;
        Ok(prototype.map(|prototype| context.lift_object(prototype)))
    }

    /// `[[SetPrototypeOf]]`.
    pub fn set_prototype_of(
        &self,
        prototype: JsPrototype,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        let object = context.object(self)?;
        let prototype = match &prototype {
            Some(prototype) => Some(context.object(prototype)?),
            None => None,
        };
        let result = context.cx().set_prototype_of(object, prototype);
        result.map_err(|thrown| context.thrown(thrown))
    }

    pub fn call(
        &self,
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        context.op(|context| {
            let function = oxide_core::Value::object(context.object(self)?);
            let this = context.lower(this)?;
            let args = context.lower_all(args)?;
            let result = context.cx().call(function, this, &args);
            context.lift_result(result)
        })
    }

    pub fn construct(
        &self,
        args: &[JsValue],
        new_target: Option<&JsObject>,
        context: &mut Context<'_>,
    ) -> JsResult<JsObject> {
        context.op(|context| {
            let function = oxide_core::Value::object(context.object(self)?);
            let new_target = match new_target {
                Some(target) => oxide_core::Value::object(context.object(target)?),
                None => function,
            };
            let args = context.lower_all(args)?;
            let result = context.cx().construct(function, &args, new_target);
            context
                .lift_result(result)?
                .into_object()
                .ok_or_else(|| JsNativeError::typ().with_message("not an object").into())
        })
    }

    /// `SetIntegrityLevel`.
    pub fn set_integrity_level(
        &self,
        level: IntegrityLevel,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        let object = context.object(self)?;
        let result = context.cx().prevent_extensions(object);
        if !result.map_err(|thrown| context.thrown(thrown))? {
            return Ok(false);
        }
        for key in self.own_property_keys(context)? {
            let mut descriptor = PropertyDescriptor::builder().configurable(false);
            if level == IntegrityLevel::Frozen {
                let Some(current) = self.get_own_property(key.clone(), context)? else {
                    continue;
                };
                if !current.is_accessor_descriptor() {
                    descriptor = descriptor.writable(false);
                }
            }
            self.define_property_or_throw(key, descriptor.build(), context)?;
        }
        Ok(true)
    }

    /// The `[[IntegrityLevel]]` question of `Object.isFrozen` and friends.
    pub fn test_integrity_level(
        &self,
        level: IntegrityLevel,
        context: &mut Context<'_>,
    ) -> JsResult<bool> {
        if self.is_extensible(context)? {
            return Ok(false);
        }
        for key in self.own_property_keys(context)? {
            if let Some(current) = self.get_own_property(key, context)?
                && (current.configurable() == Some(true)
                    || level == IntegrityLevel::Frozen && current.writable() == Some(true))
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether `value` has this constructor's `prototype` on its chain, from
    /// `Symbol.hasInstance`'s default.
    pub(crate) fn length_of_array_like(&self, context: &mut Context<'_>) -> JsResult<u64> {
        self.get(js_string!("length"), context)?.to_length(context)
    }
}

/// How firmly an object is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntegrityLevel {
    Sealed,
    Frozen,
}

impl IntegrityLevel {
    pub const fn is_sealed(&self) -> bool {
        matches!(self, Self::Sealed)
    }

    pub const fn is_frozen(&self) -> bool {
        matches!(self, Self::Frozen)
    }
}

impl From<JsFunction> for Option<JsObject> {
    fn from(function: JsFunction) -> Self {
        Some(function.into())
    }
}

impl Context<'_> {
    pub(crate) fn lift_object(&self, object: ObjectId) -> JsObject {
        JsObject::lifted(self.heap_ref(), object)
    }

    /// The heap object of `object`, made now for a lazy one. `object` keeps
    /// it alive.
    pub(crate) fn object<T>(&mut self, object: &JsObject<T>) -> JsResult<ObjectId> {
        let root = match &object.repr {
            Repr::Live(live) => &live.root,
            Repr::Lazy(lazy) => match lazy.live.get() {
                Some(root) => root,
                None => {
                    let made = self.make(&lazy.recipe)?;
                    let root = self.cx().root(oxide_core::Value::object(made));
                    lazy.live.get_or_init(|| root)
                }
            },
        };
        match root.value().as_object() {
            Some(id) if root.belongs_to(self.cx().heap().handles()) => Ok(id),
            _ => Err(JsNativeError::typ()
                .with_message("an object of another context")
                .into()),
        }
    }

    fn make(&mut self, recipe: &Recipe) -> JsResult<ObjectId> {
        let made = match recipe {
            Recipe::Host {
                prototype,
                data,
                trace,
            } => {
                let prototype = match prototype {
                    Some(prototype) => Some(self.object(prototype)?),
                    None => None,
                };
                self.cx()
                    .new_traced_object(prototype, Rc::clone(data), *trace)
            }
            Recipe::Ordinary { prototype } => {
                let prototype = match prototype {
                    LazyPrototype::Null => None,
                    LazyPrototype::Object => {
                        Some(self.cx().intrinsic(oxide_core::Intrinsic::ObjectPrototype))
                    }
                };
                self.cx().new_object_with_prototype(prototype)
            }
            Recipe::Function(recipe) => self.make_function(recipe),
        };
        made.map_err(|error| self.heap_error(error))
    }
}

/// The datum and trace function of `function`'s captures, for its object.
pub(crate) fn host_datum<T: Trace + 'static>(data: T) -> (Rc<dyn Any>, HostTrace) {
    (
        Rc::new(HostCell(RefCell::new(Some(Object { data })))),
        trace_host::<T>,
    )
}

/// The data of type `T` in a host object's datum, unless borrowed mutably.
pub(crate) fn host_ref<T: Trace + 'static>(data: &dyn Any) -> Option<Ref<'_, T>> {
    let cell = data.downcast_ref::<HostCell<T>>()?.0.try_borrow().ok()?;
    Ref::filter_map(cell, |object| object.as_ref().map(Object::data)).ok()
}

/// Reads a [`host_datum`].
pub(crate) fn read_datum<T: Trace + 'static, R>(
    data: &dyn Any,
    read: impl FnOnce(&T) -> R,
) -> Option<R> {
    let cell = data.downcast_ref::<HostCell<T>>()?.0.try_borrow().ok()?;
    cell.as_ref().map(|object| read(&object.data))
}
