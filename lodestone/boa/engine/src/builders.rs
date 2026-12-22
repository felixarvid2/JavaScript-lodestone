//! Builders for functions, constructors and objects.

use oxide_core::Intrinsic;

use crate::builtins_js::JsFunction;
pub use crate::intrinsics::StandardConstructor;
use crate::native_function::{NativeFunction, function_object};
use crate::object::{JsPrototype, NativeObject};
use crate::property::{Attribute, PropertyDescriptor, PropertyKey};
use crate::realm::Realm;
use crate::value::JsSymbol;
use crate::{Context, JsData, JsObject, JsString, JsValue, js_string};

/// A method's property key and its function's `name`.
#[derive(Debug, Clone)]
pub struct FunctionBinding {
    pub(crate) binding: PropertyKey,
    pub(crate) name: JsString,
}

impl From<JsString> for FunctionBinding {
    fn from(name: JsString) -> Self {
        FunctionBinding {
            binding: name.clone().into(),
            name,
        }
    }
}

impl From<JsSymbol> for FunctionBinding {
    fn from(symbol: JsSymbol) -> Self {
        let name = match symbol.description() {
            Some(description) => js_string!("[", description, "]"),
            None => JsString::default(),
        };
        FunctionBinding {
            binding: symbol.into(),
            name,
        }
    }
}

impl<B: Into<PropertyKey>, N: Into<JsString>> From<(B, N)> for FunctionBinding {
    fn from((binding, name): (B, N)) -> Self {
        FunctionBinding {
            binding: binding.into(),
            name: name.into(),
        }
    }
}

/// Builds a function object.
#[derive(Debug)]
pub struct FunctionObjectBuilder {
    function: NativeFunction,
    name: JsString,
    length: usize,
    constructor: bool,
}

impl FunctionObjectBuilder {
    pub fn new(_: &Realm, function: NativeFunction) -> Self {
        FunctionObjectBuilder {
            function,
            name: JsString::default(),
            length: 0,
            constructor: false,
        }
    }

    pub fn name<N: Into<JsString>>(mut self, name: N) -> Self {
        self.name = name.into();
        self
    }

    pub fn length(mut self, length: usize) -> Self {
        self.length = length;
        self
    }

    pub fn constructor(mut self, yes: bool) -> Self {
        self.constructor = yes;
        self
    }

    pub fn build(self) -> JsFunction {
        let object = function_object(self.function, self.name, self.length, self.constructor);
        JsFunction::from_object(object).expect("a function")
    }
}

fn data(value: JsValue, attribute: Attribute) -> PropertyDescriptor {
    PropertyDescriptor::builder()
        .value(value)
        .writable(attribute.writable())
        .enumerable(attribute.enumerable())
        .configurable(attribute.configurable())
        .build()
}

fn accessor(
    get: Option<JsFunction>,
    set: Option<JsFunction>,
    attribute: Attribute,
) -> PropertyDescriptor {
    PropertyDescriptor::builder()
        .get(get.map(JsObject::from))
        .set(set.map(JsObject::from))
        .enumerable(attribute.enumerable())
        .configurable(attribute.configurable())
        .build()
}

fn method(
    function: NativeFunction,
    binding: &FunctionBinding,
    length: usize,
) -> PropertyDescriptor {
    data(
        function_object(function, binding.name.clone(), length, false).into(),
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
}

/// Builds an object and its properties.
pub struct ObjectInitializer<'ctx> {
    context: Context<'ctx>,
    object: JsObject,
}

impl<'ctx> ObjectInitializer<'ctx> {
    pub fn new(context: &'ctx mut Context<'_>) -> Self {
        let object = JsObject::with_object_proto(context.intrinsics());
        ObjectInitializer {
            context: context.reborrow(),
            object,
        }
    }

    pub fn with_native_data<T: NativeObject + JsData>(
        data: T,
        context: &'ctx mut Context<'_>,
    ) -> Self {
        let prototype = context.intrinsic(Intrinsic::ObjectPrototype);
        Self::with_native_data_and_proto(data, prototype, context)
    }

    pub fn with_native_data_and_proto<T: NativeObject + JsData>(
        data: T,
        prototype: JsObject,
        context: &'ctx mut Context<'_>,
    ) -> Self {
        let object = JsObject::from_proto_and_data(prototype, data);
        ObjectInitializer {
            context: context.reborrow(),
            object,
        }
    }

    pub fn function<B: Into<FunctionBinding>>(
        &mut self,
        function: NativeFunction,
        binding: B,
        length: usize,
    ) -> &mut Self {
        let binding = binding.into();
        let method = method(function, &binding, length);
        self.object
            .insert(binding.binding, method, &mut self.context);
        self
    }

    pub fn property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> &mut Self {
        self.object
            .insert(key, data(value.into(), attribute), &mut self.context);
        self
    }

    pub fn accessor<K: Into<PropertyKey>>(
        &mut self,
        key: K,
        get: Option<JsFunction>,
        set: Option<JsFunction>,
        attribute: Attribute,
    ) -> &mut Self {
        self.object
            .insert(key, accessor(get, set, attribute), &mut self.context);
        self
    }

    pub fn build(&mut self) -> JsObject {
        self.object.clone()
    }

    pub fn context(&mut self) -> &mut Context<'ctx> {
        &mut self.context
    }
}

/// Builds a constructor and its prototype.
pub struct ConstructorBuilder<'ctx> {
    context: Context<'ctx>,
    function: NativeFunction,
    name: JsString,
    length: usize,
    constructor: bool,
    has_prototype_property: bool,
    /// The prototype's prototype, when not `Object.prototype`.
    inherit: Option<JsPrototype>,
    /// The constructor's prototype, when not `Function.prototype`.
    custom_prototype: Option<JsPrototype>,
    properties: Vec<(PropertyKey, PropertyDescriptor)>,
    statics: Vec<(PropertyKey, PropertyDescriptor)>,
}

impl<'ctx> ConstructorBuilder<'ctx> {
    pub fn new(context: &'ctx mut Context<'_>, function: NativeFunction) -> Self {
        ConstructorBuilder {
            context: context.reborrow(),
            function,
            name: JsString::default(),
            length: 0,
            constructor: true,
            has_prototype_property: true,
            inherit: None,
            custom_prototype: None,
            properties: Vec::new(),
            statics: Vec::new(),
        }
    }

    pub fn method<B: Into<FunctionBinding>>(
        &mut self,
        function: NativeFunction,
        binding: B,
        length: usize,
    ) -> &mut Self {
        let binding = binding.into();
        let method = method(function, &binding, length);
        self.properties.push((binding.binding, method));
        self
    }

    pub fn static_method<B: Into<FunctionBinding>>(
        &mut self,
        function: NativeFunction,
        binding: B,
        length: usize,
    ) -> &mut Self {
        let binding = binding.into();
        let method = method(function, &binding, length);
        self.statics.push((binding.binding, method));
        self
    }

    pub fn property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> &mut Self {
        self.properties
            .push((key.into(), data(value.into(), attribute)));
        self
    }

    pub fn static_property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> &mut Self {
        self.statics
            .push((key.into(), data(value.into(), attribute)));
        self
    }

    pub fn accessor<K: Into<PropertyKey>>(
        &mut self,
        key: K,
        get: Option<JsFunction>,
        set: Option<JsFunction>,
        attribute: Attribute,
    ) -> &mut Self {
        self.properties
            .push((key.into(), accessor(get, set, attribute)));
        self
    }

    pub fn static_accessor<K: Into<PropertyKey>>(
        &mut self,
        key: K,
        get: Option<JsFunction>,
        set: Option<JsFunction>,
        attribute: Attribute,
    ) -> &mut Self {
        self.statics
            .push((key.into(), accessor(get, set, attribute)));
        self
    }

    pub fn property_descriptor<K: Into<PropertyKey>, P: Into<PropertyDescriptor>>(
        &mut self,
        key: K,
        property: P,
    ) -> &mut Self {
        self.properties.push((key.into(), property.into()));
        self
    }

    pub fn static_property_descriptor<K: Into<PropertyKey>, P: Into<PropertyDescriptor>>(
        &mut self,
        key: K,
        property: P,
    ) -> &mut Self {
        self.statics.push((key.into(), property.into()));
        self
    }

    pub fn length(&mut self, length: usize) -> &mut Self {
        self.length = length;
        self
    }

    pub fn name<N: AsRef<str>>(&mut self, name: N) -> &mut Self {
        self.name = name.as_ref().into();
        self
    }

    pub fn constructor(&mut self, constructor: bool) -> &mut Self {
        self.constructor = constructor;
        self
    }

    pub fn inherit<O: Into<JsPrototype>>(&mut self, prototype: O) -> &mut Self {
        self.inherit = Some(prototype.into());
        self
    }

    pub fn custom_prototype<O: Into<JsPrototype>>(&mut self, prototype: O) -> &mut Self {
        self.custom_prototype = Some(prototype.into());
        self
    }

    pub fn has_prototype_property(&mut self, has_prototype_property: bool) -> &mut Self {
        self.has_prototype_property = has_prototype_property;
        self
    }

    pub fn context(&mut self) -> &mut Context<'ctx> {
        &mut self.context
    }

    /// Makes the constructor and its prototype. A full heap leaves
    /// properties out: the next operation that can fail reports it.
    pub fn build(&mut self) -> StandardConstructor {
        let context = &mut self.context;
        let constructor = function_object(
            self.function.clone(),
            self.name.clone(),
            self.length,
            self.constructor,
        );
        if let Some(prototype) = self.custom_prototype.take() {
            let _ = constructor.set_prototype_of(prototype, context);
        }
        let prototype = match self.inherit.take() {
            None => JsObject::with_object_proto(context.intrinsics()),
            Some(None) => JsObject::with_null_proto(),
            Some(Some(parent)) => {
                let prototype = JsObject::with_null_proto();
                let _ = prototype.set_prototype_of(Some(parent), context);
                prototype
            }
        };
        for (key, descriptor) in self.statics.drain(..) {
            constructor.insert(key, descriptor, context);
        }
        if self.has_prototype_property {
            constructor.insert(
                js_string!("prototype"),
                data(prototype.clone().into(), Attribute::empty()),
                context,
            );
        }
        prototype.insert(
            js_string!("constructor"),
            data(
                constructor.clone().into(),
                Attribute::WRITABLE | Attribute::CONFIGURABLE,
            ),
            context,
        );
        for (key, descriptor) in self.properties.drain(..) {
            prototype.insert(key, descriptor, context);
        }
        StandardConstructor {
            constructor,
            prototype,
        }
    }
}
