//! Native classes: a Rust type whose values JavaScript holds as objects.

use std::any::TypeId;

use crate::builtins_js::JsFunction;
use crate::context::Context;
use crate::intrinsics::StandardConstructor;
use crate::native_function::NativeFunction;
use crate::object::{ConstructorBuilder, FunctionBinding, JsObject, NativeObject};
use crate::property::{Attribute, PropertyDescriptor, PropertyKey};
use crate::{JsData, JsNativeError, JsResult, JsString, JsValue, js_string};

/// A Rust type JavaScript can construct and hold.
///
/// [`Context::register_global_class`] makes its constructor and prototype.
pub trait Class: NativeObject + JsData + Sized {
    /// The global's name, and the constructor's.
    const NAME: &'static str;
    /// The constructor's `length`.
    const LENGTH: usize = 0;
    /// The attributes of the global property.
    const ATTRIBUTES: Attribute = Attribute::all();

    /// Adds the properties and methods.
    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()>;

    /// The data of an instance made by `new`.
    fn data_constructor(
        new_target: &JsValue,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<Self>;

    /// Sets up the new object beyond its data.
    fn object_constructor(
        _instance: &JsObject<Self>,
        _args: &[JsValue],
        _context: &mut Context<'_>,
    ) -> JsResult<()> {
        Ok(())
    }

    /// What `new` does.
    ///
    /// # Errors
    ///
    /// Throws without `new_target`, when the class is not registered, and
    /// what the two constructors throw.
    fn construct(
        new_target: &JsValue,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<JsObject> {
        if new_target.is_undefined() {
            return Err(JsNativeError::typ()
                .with_message(format!(
                    "cannot call constructor of native class `{}` without new",
                    Self::NAME
                ))
                .into());
        }
        // A subclass has a prototype of its own.
        let own = match new_target.as_object() {
            Some(target) => target.get(js_string!("prototype"), context)?.as_object(),
            None => None,
        };
        let prototype = match own {
            Some(prototype) => prototype,
            None => registered::<Self>(context)?.prototype(),
        };
        let data = Self::data_constructor(new_target, args, context)?;
        let object = instance(prototype, data, context)?;
        Self::object_constructor(&object, args, context)?;
        Ok(object.upcast())
    }

    /// An instance that holds `data`, without running
    /// [`data_constructor`](Class::data_constructor).
    ///
    /// # Errors
    ///
    /// Throws when the class is not registered, and what
    /// [`object_constructor`](Class::object_constructor) throws.
    fn from_data(data: Self, context: &mut Context<'_>) -> JsResult<JsObject> {
        let prototype = registered::<Self>(context)?.prototype();
        let object = instance(prototype, data, context)?;
        Self::object_constructor(&object, &[], context)?;
        Ok(object.upcast())
    }
}

fn registered<T: Class>(context: &Context<'_>) -> JsResult<StandardConstructor> {
    context.get_global_class::<T>().ok_or_else(|| {
        JsNativeError::typ()
            .with_message(format!("native class `{}` is not registered", T::NAME))
            .into()
    })
}

fn instance<T: Class>(
    prototype: JsObject,
    data: T,
    context: &mut Context<'_>,
) -> JsResult<JsObject<T>> {
    let object = JsObject::from_proto_and_data(prototype, data);
    // The heap object is made now, so that a full heap is reported here and
    // the object hashes the same from the start.
    context.object(&object)?;
    Ok(object.cast())
}

/// The constructor's body. As every native constructor, it is given
/// `new.target` as `this`.
fn construct<T: Class>(
    new_target: &JsValue,
    args: &[JsValue],
    context: &mut Context<'_>,
) -> JsResult<JsValue> {
    T::construct(new_target, args, context).map(JsValue::from)
}

/// What [`Class::init`] adds to: methods, properties and accessors of the
/// prototype, and static ones of the constructor.
pub struct ClassBuilder<'ctx> {
    builder: ConstructorBuilder<'ctx>,
}

impl<'ctx> ClassBuilder<'ctx> {
    pub fn new<T: Class>(context: &'ctx mut Context<'_>) -> Self {
        let mut builder =
            ConstructorBuilder::new(context, NativeFunction::from_fn_ptr(construct::<T>));
        builder.name(T::NAME);
        builder.length(T::LENGTH);
        ClassBuilder { builder }
    }

    /// Makes the constructor and its prototype.
    #[must_use]
    pub fn build(mut self) -> StandardConstructor {
        self.builder.build()
    }

    pub fn method<N: Into<FunctionBinding>>(
        &mut self,
        name: N,
        length: usize,
        function: NativeFunction,
    ) -> &mut Self {
        self.builder.method(function, name, length);
        self
    }

    pub fn static_method<N: Into<FunctionBinding>>(
        &mut self,
        name: N,
        length: usize,
        function: NativeFunction,
    ) -> &mut Self {
        self.builder.static_method(function, name, length);
        self
    }

    pub fn property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> &mut Self {
        self.builder.property(key, value, attribute);
        self
    }

    pub fn static_property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> &mut Self {
        self.builder.static_property(key, value, attribute);
        self
    }

    pub fn accessor<K: Into<PropertyKey>>(
        &mut self,
        key: K,
        get: Option<JsFunction>,
        set: Option<JsFunction>,
        attribute: Attribute,
    ) -> &mut Self {
        self.builder.accessor(key, get, set, attribute);
        self
    }

    pub fn static_accessor<K: Into<PropertyKey>>(
        &mut self,
        key: K,
        get: Option<JsFunction>,
        set: Option<JsFunction>,
        attribute: Attribute,
    ) -> &mut Self {
        self.builder.static_accessor(key, get, set, attribute);
        self
    }

    pub fn property_descriptor<K: Into<PropertyKey>, P: Into<PropertyDescriptor>>(
        &mut self,
        key: K,
        property: P,
    ) -> &mut Self {
        self.builder.property_descriptor(key, property);
        self
    }

    pub fn static_property_descriptor<K: Into<PropertyKey>, P: Into<PropertyDescriptor>>(
        &mut self,
        key: K,
        property: P,
    ) -> &mut Self {
        self.builder.static_property_descriptor(key, property);
        self
    }

    pub fn context(&mut self) -> &mut Context<'ctx> {
        self.builder.context()
    }
}

impl Context<'_> {
    /// Makes `C`'s constructor and prototype and defines the global.
    ///
    /// # Errors
    ///
    /// Throws when `C` is registered already, and what [`Class::init`]
    /// throws.
    pub fn register_global_class<C: Class>(&mut self) -> JsResult<()> {
        if self.has_global_class::<C>() {
            return Err(JsNativeError::typ()
                .with_message("cannot register a class twice")
                .into());
        }
        let mut builder = ClassBuilder::new::<C>(self);
        C::init(&mut builder)?;
        let class = builder.build();
        self.register_global_property(JsString::from(C::NAME), class.constructor(), C::ATTRIBUTES)?;
        self.state
            .classes
            .borrow_mut()
            .insert(TypeId::of::<C>(), class);
        Ok(())
    }

    /// Deletes the global and forgets the class; what it was, if it was
    /// registered.
    ///
    /// # Errors
    ///
    /// Throws when the global cannot be deleted.
    pub fn unregister_global_class<C: Class>(&mut self) -> JsResult<Option<StandardConstructor>> {
        self.global_object()
            .delete_property_or_throw(JsString::from(C::NAME), self)?;
        Ok(self.state.classes.borrow_mut().remove(&TypeId::of::<C>()))
    }

    pub fn has_global_class<C: Class>(&self) -> bool {
        self.state.classes.borrow().contains_key(&TypeId::of::<C>())
    }

    /// The constructor and prototype of `C`, if it is registered.
    pub fn get_global_class<C: Class>(&self) -> Option<StandardConstructor> {
        self.state.classes.borrow().get(&TypeId::of::<C>()).cloned()
    }
}
