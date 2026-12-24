//! Scripts and their source.

use std::path::Path;

use oxide_core::Value;

use crate::object::JsObject;
use crate::realm::Realm;
use crate::{Context, JsError, JsNativeError, JsResult, JsString, JsValue};

/// Source text and the path its positions name.
#[derive(Clone, Debug)]
pub struct Source<'a> {
    text: Text<'a>,
    path: Option<&'a Path>,
}

#[derive(Clone, Debug)]
enum Text<'a> {
    Utf8(&'a [u8]),
    Utf16(&'a [u16]),
}

impl<'a> Source<'a> {
    pub fn from_bytes<T: AsRef<[u8]> + ?Sized>(source: &'a T) -> Self {
        Source {
            text: Text::Utf8(source.as_ref()),
            path: None,
        }
    }

    pub fn from_utf16(source: &'a [u16]) -> Self {
        Source {
            text: Text::Utf16(source),
            path: None,
        }
    }

    pub fn with_path<'b>(self, path: &'b Path) -> Source<'b>
    where
        'a: 'b,
    {
        Source {
            text: self.text,
            path: Some(path),
        }
    }

    pub fn path(&self) -> Option<&'a Path> {
        self.path
    }

    pub(crate) fn bytes(&self) -> std::borrow::Cow<'a, [u8]> {
        match self.text {
            Text::Utf8(text) => text.into(),
            Text::Utf16(units) => String::from_utf16_lossy(units).into_bytes().into(),
        }
    }

    pub(crate) fn filename(&self) -> &'a str {
        self.path.and_then(Path::to_str).unwrap_or(UNNAMED)
    }
}

/// The file name of code without a path.
pub(crate) const UNNAMED: &str = "unknown at ";

/// Keeps what this thread compiles while the partition stays the same: the
/// site in the tab, so that a page can find out nothing about another site by
/// the time its scripts take. Not Boa's: it has no code cache.
pub use quickjs_oxide::engine::api::embedder::partition_code_cache;

/// A script or module that a thread without a context parsed. Not Boa's.
pub use quickjs_oxide::engine::api::embedder::{CodeCache, Prepared, is_parsed};

/// A parsed script.
#[derive(Clone, Debug)]
pub struct Script {
    function: JsObject,
}

impl Script {
    pub fn parse(
        source: Source<'_>,
        _: Option<Realm>,
        context: &mut Context<'_>,
    ) -> JsResult<Self> {
        let bytes = source.bytes();
        // An image that does not load (out of memory, another engine's) is
        // passed over: the compiler reports what is wrong.
        if let Some(image) = crate::images::find(&bytes, source.path)
            && let Ok(function) = context.cx().load_own_image(image)
        {
            return Ok(Script {
                function: context.lift_object(function),
            });
        }
        let compiled = quickjs_oxide::engine::api::embedder::compile_script(
            &mut context.cx(),
            &bytes,
            source.filename(),
        );
        match compiled {
            Ok(function) => Ok(Script {
                function: context.lift_object(function),
            }),
            Err(error) => Err(context.compile_error(&error)),
        }
    }

    /// The source text of the first function in the script.
    pub fn first_function_source(&self, context: &mut Context<'_>) -> Option<JsString> {
        let function = context.object(&self.function).ok()?;
        context
            .cx()
            .inner_function_source(function)
            .map(JsString::from)
    }

    pub fn evaluate(&self, context: &mut Context<'_>) -> JsResult<JsValue> {
        context.op(|context| {
            let function = context.object(&self.function)?;
            let this = Value::object(context.cx().global_object());
            let result = context.cx().call(Value::object(function), this, &[]);
            context.lift_result(result)
        })
    }

    pub async fn evaluate_async(&self, context: &mut Context<'_>) -> JsResult<JsValue> {
        self.evaluate(context)
    }

    /// Runs the script. It never waits: a deadline stops it from the inside
    /// ([`Context::set_deadline`]), so `budget` has no use.
    pub async fn evaluate_async_with_budget(
        &self,
        context: &mut Context<'_>,
        _budget: u32,
    ) -> JsResult<JsValue> {
        self.evaluate(context)
    }
}

impl Context<'_> {
    pub(crate) fn compile_error(
        &mut self,
        error: &oxide_core::vm::compile::CompileError,
    ) -> JsError {
        match error.thrown {
            Some(value) => self.thrown(oxide_core::Throw(value)),
            None => JsNativeError::from_compile(error).into(),
        }
    }
}
