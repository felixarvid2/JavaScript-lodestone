//! Marker types for the engine's own classes, where Boa has their data.

use oxide_core::ObjectClass;

use crate::JsData;

macro_rules! markers {
    ($($(#[$doc:meta])* $name:ident $class:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Debug, boa_gc::Trace, boa_gc::Finalize)]
        pub struct $name;

        impl JsData for $name {
            fn class() -> Option<ObjectClass> {
                Some(ObjectClass::$class)
            }
        }
    )*};
}

pub mod promise {
    use super::*;
    use crate::JsValue;
    pub use crate::builtins_js::ResolvingFunctions;

    markers! {
        /// The class of promises.
        Promise Promise;
    }

    /// What a rejection tracker is told.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OperationType {
        /// A promise without a handler was rejected.
        Reject,
        /// A rejected promise got its first handler.
        Handle,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub enum PromiseState {
        Pending,
        Fulfilled(JsValue),
        Rejected(JsValue),
    }

    impl PromiseState {
        pub fn as_fulfilled(&self) -> Option<&JsValue> {
            match self {
                PromiseState::Fulfilled(value) => Some(value),
                _ => None,
            }
        }

        pub fn as_rejected(&self) -> Option<&JsValue> {
            match self {
                PromiseState::Rejected(value) => Some(value),
                _ => None,
            }
        }
    }
}

pub mod function {
    use super::*;

    markers! {
        /// The class of functions written in JavaScript.
        OrdinaryFunction Function;
        /// The class of `bind`'s results.
        BoundFunction BoundFunction;
    }
}

pub mod typed_array {
    pub use crate::builtins_js::TypedArrayKind;
}
