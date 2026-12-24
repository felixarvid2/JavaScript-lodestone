//! The language's own objects, read without running script.

use oxide_core::Intrinsic;

use crate::builtins_js::JsFunction;
use crate::{Context, Finalize, JsObject, Trace};

/// A context's intrinsic objects.
#[derive(Clone, Copy)]
pub struct Intrinsics<'c>(pub(crate) &'c Context<'c>);

/// A builtin's constructor and prototype.
#[derive(Clone)]
pub struct StandardConstructor {
    pub(crate) constructor: JsObject,
    pub(crate) prototype: JsObject,
}

impl StandardConstructor {
    pub fn constructor(&self) -> JsObject {
        self.constructor.clone()
    }

    pub fn prototype(&self) -> JsObject {
        self.prototype.clone()
    }
}

#[derive(Clone, Copy)]
pub struct StandardConstructors<'c>(&'c Context<'c>);

#[derive(Clone, Copy)]
pub struct IntrinsicObjects<'c>(&'c Context<'c>);

impl<'c> Intrinsics<'c> {
    pub fn constructors(self) -> StandardConstructors<'c> {
        StandardConstructors(self.0)
    }

    pub fn objects(self) -> IntrinsicObjects<'c> {
        IntrinsicObjects(self.0)
    }
}

macro_rules! constructors {
    ($($name:ident $constructor:ident $prototype:ident,)*) => {
        impl StandardConstructors<'_> {
            $(pub fn $name(self) -> StandardConstructor {
                StandardConstructor {
                    constructor: self.0.intrinsic(Intrinsic::$constructor),
                    prototype: self.0.intrinsic(Intrinsic::$prototype),
                }
            })*
        }
    };
}

constructors! {
    object Object ObjectPrototype,
    function Function FunctionPrototype,
    array Array ArrayPrototype,
    string String StringPrototype,
    number Number NumberPrototype,
    boolean Boolean BooleanPrototype,
    symbol Symbol SymbolPrototype,
    bigint BigInt BigIntPrototype,
    date Date DatePrototype,
    regexp RegExp RegExpPrototype,
    promise Promise PromisePrototype,
    array_buffer ArrayBuffer ArrayBufferPrototype,
    typed_array TypedArray TypedArrayPrototype,
    typed_uint8_array Uint8Array Uint8ArrayPrototype,
}

impl StandardConstructors<'_> {
    pub fn error(self) -> StandardConstructor {
        StandardConstructor {
            constructor: self.0.state.objects().error.clone(),
            prototype: self.0.intrinsic(Intrinsic::ErrorPrototype),
        }
    }
}

impl IntrinsicObjects<'_> {
    pub fn array_prototype_values(self) -> JsFunction {
        function(self.0.intrinsic(Intrinsic::ArrayValues))
    }

    pub fn eval(self) -> JsFunction {
        function(self.0.intrinsic(Intrinsic::Eval))
    }

    pub fn parse_int(self) -> JsFunction {
        function(self.0.state.objects().parse_int.clone())
    }

    pub fn parse_float(self) -> JsFunction {
        function(self.0.state.objects().parse_float.clone())
    }

    /// The `Proxy` constructor.
    pub fn proxy(self) -> JsObject {
        self.0.state.objects().proxy.clone()
    }

    pub fn reflect(self) -> JsObject {
        self.0.state.objects().reflect.clone()
    }
}

fn function(object: JsObject) -> JsFunction {
    JsFunction::from_object(object).expect("an intrinsic function")
}

/// Globals read once, before any script could change them.
#[derive(Trace, Finalize)]
pub(crate) struct Originals {
    pub error: JsObject,
    pub reflect: JsObject,
    pub proxy: JsObject,
    pub parse_int: JsObject,
    pub parse_float: JsObject,
    pub regexp_exec: JsObject,
    pub weak_map: JsObject,
    /// `get`, `set`, `has` and `delete` of `WeakMap.prototype`.
    pub weak_map_methods: [JsObject; 4],
}

impl Context<'_> {
    pub(crate) fn intrinsic(&self, intrinsic: Intrinsic) -> JsObject {
        self.lift_object(self.realm_ref().intrinsic(intrinsic))
    }
}
