//! Boa 0.22's embedding API, as far as Lodestone uses it, over Lodestone's
//! own JavaScript engine.
//!
//! The crate has Boa's name so that a `[patch.crates-io]` entry swaps the
//! engines. What differs is in `README.md`.

pub mod builders;
pub mod builtins;
pub mod builtins_js;
pub mod class;
pub mod context;
pub mod error;
mod host;
pub mod images;
pub mod intrinsics;
pub mod job;
pub mod module;
pub mod native_function;
pub mod object;
pub mod property;
pub mod realm;
pub mod script;
pub mod string;
pub mod traps;
pub mod value;
pub mod vm;

pub use boa_gc::{Finalize, Trace};
pub use boa_macros::JsData;
pub use context::Context;
pub use error::{JsError, JsNativeError, JsNativeErrorKind};
pub use module::Module;
pub use native_function::NativeFunction;
pub use object::{JsData, JsObject, NativeObject};
pub use script::{Script, Source};
pub use string::{JsStr, JsString};
pub use value::{JsArgs, JsBigInt, JsSymbol, JsValue, JsVariant};

/// The result of what can throw.
pub type JsResult<T> = Result<T, JsError>;

// The derives name the crate by its public path.
extern crate self as boa_engine;
