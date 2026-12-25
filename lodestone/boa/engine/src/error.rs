//! Errors: thrown values, native errors not yet objects, and stops the
//! script cannot catch.

use std::borrow::Cow;
use std::fmt;
use std::rc::Rc;

use boa_gc::{Finalize, Trace, Tracer};
use oxide_core::ErrorKind;

use crate::{Context, JsObject, JsResult, JsValue, js_string};

/// The kind of a [`JsNativeError`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum JsNativeErrorKind {
    Aggregate(Vec<JsError>),
    Error,
    Eval,
    Range,
    Reference,
    Syntax,
    Type,
    Uri,
}

impl JsNativeErrorKind {
    fn core(&self) -> ErrorKind {
        match self {
            Self::Aggregate(_) => ErrorKind::Aggregate,
            Self::Error => ErrorKind::Error,
            Self::Eval => ErrorKind::Eval,
            Self::Range => ErrorKind::Range,
            Self::Reference => ErrorKind::Reference,
            Self::Syntax => ErrorKind::Syntax,
            Self::Type => ErrorKind::Type,
            Self::Uri => ErrorKind::Uri,
        }
    }

    fn from_core(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Eval => Self::Eval,
            ErrorKind::Range => Self::Range,
            ErrorKind::Reference => Self::Reference,
            ErrorKind::Syntax => Self::Syntax,
            ErrorKind::Type => Self::Type,
            ErrorKind::Uri => Self::Uri,
            _ => Self::Error,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Error" => Self::Error,
            "EvalError" => Self::Eval,
            "RangeError" => Self::Range,
            "ReferenceError" => Self::Reference,
            "SyntaxError" => Self::Syntax,
            "TypeError" => Self::Type,
            "URIError" => Self::Uri,
            _ => return None,
        })
    }
}

impl fmt::Display for JsNativeErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.core().name())
    }
}

/// An error of the language that is not an object yet.
#[derive(Clone, Debug, PartialEq)]
pub struct JsNativeError {
    kind: JsNativeErrorKind,
    message: Cow<'static, str>,
    cause: Option<Box<JsError>>,
    /// The file, line and column of a syntax error.
    location: Option<(Rc<str>, u32, u32)>,
}

macro_rules! kinds {
    ($($make:ident $is:ident $kind:ident,)*) => {$(
        pub const fn $make() -> Self {
            Self::new(JsNativeErrorKind::$kind)
        }

        pub const fn $is(&self) -> bool {
            matches!(self.kind, JsNativeErrorKind::$kind)
        }
    )*};
}

impl JsNativeError {
    const fn new(kind: JsNativeErrorKind) -> Self {
        JsNativeError {
            kind,
            message: Cow::Borrowed(""),
            cause: None,
            location: None,
        }
    }

    pub const fn aggregate(errors: Vec<JsError>) -> Self {
        Self::new(JsNativeErrorKind::Aggregate(errors))
    }

    kinds! {
        error is_error Error,
        eval is_eval Eval,
        range is_range Range,
        reference is_reference Reference,
        syntax is_syntax Syntax,
        typ is_type Type,
        uri is_uri Uri,
    }

    pub fn with_message<S: Into<Cow<'static, str>>>(mut self, message: S) -> Self {
        self.message = message.into();
        self
    }

    pub fn with_cause<V: Into<JsError>>(mut self, cause: V) -> Self {
        self.cause = Some(Box::new(cause.into()));
        self
    }

    pub fn kind(&self) -> &JsNativeErrorKind {
        &self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn cause(&self) -> Option<&JsError> {
        self.cause.as_deref()
    }

    /// The error of a failed compilation.
    pub(crate) fn from_compile(error: &oxide_core::vm::compile::CompileError) -> Self {
        let mut native =
            Self::new(JsNativeErrorKind::from_core(error.kind)).with_message(error.message.clone());
        native.location = error
            .location
            .as_ref()
            .map(|(file, line, column)| (Rc::from(&**file), *line, *column));
        native
    }

    pub fn into_opaque(self, context: &mut Context<'_>) -> JsObject {
        match self.make(context) {
            Ok(object) => object,
            // The heap is full: its preallocated error.
            Err(_) => {
                let error = context
                    .cx()
                    .intrinsic(oxide_core::Intrinsic::OutOfMemoryError);
                context.lift_object(error)
            }
        }
    }

    fn make(self, context: &mut Context<'_>) -> JsResult<JsObject> {
        let made = match &self.location {
            Some((file, line, column)) => context.cx().new_located_error(
                self.kind.core(),
                &self.message,
                file,
                *line,
                *column,
            ),
            None => context.cx().new_error(self.kind.core(), &self.message),
        };
        let error = made.map_err(|error| context.heap_error(error))?;
        let object = context.lift_object(error.as_object().expect("an error object"));
        let hidden = |value: JsValue| {
            crate::property::PropertyDescriptor::builder()
                .value(value)
                .writable(true)
                .enumerable(false)
                .configurable(true)
                .build()
        };
        if let Some(cause) = self.cause {
            let cause = cause.into_opaque(context)?;
            object.define_property_or_throw(js_string!("cause"), hidden(cause), context)?;
        }
        if let JsNativeErrorKind::Aggregate(errors) = self.kind {
            let errors = errors
                .into_iter()
                .map(|error| error.into_opaque(context))
                .collect::<JsResult<Vec<_>>>()?;
            let errors = crate::builtins_js::JsArray::from_iter(errors, context);
            object.define_property_or_throw(
                js_string!("errors"),
                hidden(errors.into()),
                context,
            )?;
        }
        Ok(object)
    }
}

impl fmt::Display for JsNativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some((file, line, column)) = &self.location {
            write!(f, " ({file}:{line}:{column})")?;
        }
        Ok(())
    }
}

impl std::error::Error for JsNativeError {}

/// A limit the script ran into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeLimitError {
    LoopIteration,
    Recursion,
    StackSize,
}

impl fmt::Display for RuntimeLimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::LoopIteration => {
                "reached the maximum number of iteration loops on this execution"
            }
            Self::Recursion => "reached the maximum number of recursive calls on this execution",
            Self::StackSize => "reached the maximum stack size on this execution",
        })
    }
}

/// A stop the script cannot catch.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    RuntimeLimit(RuntimeLimitError),
    /// The host's deadline passed, or it asked the script to stop.
    Interrupted,
    Panic(Box<str>),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RuntimeLimit(limit) => write!(f, "RuntimeLimitError: {limit}"),
            Self::Interrupted => f.write_str("the script was interrupted"),
            Self::Panic(message) => write!(f, "EnginePanic: {message}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// A failure of the engine's host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanicError(Box<str>);

impl PanicError {
    pub fn new<S: Into<Box<str>>>(message: S) -> Self {
        PanicError(message.into())
    }
}

#[derive(Clone, Debug)]
enum Repr {
    Native(JsNativeError),
    Opaque {
        value: JsValue,
        /// What it says, read when it was thrown.
        shown: Option<Rc<str>>,
    },
    Engine(EngineError),
}

/// What went wrong in the engine: the `Err` of [`JsResult`].
#[derive(Clone, Debug)]
pub struct JsError(Box<Repr>);

impl JsError {
    pub fn from_native(error: JsNativeError) -> Self {
        JsError(Box::new(Repr::Native(error)))
    }

    pub fn from_opaque(value: JsValue) -> Self {
        JsError(Box::new(Repr::Opaque { value, shown: None }))
    }

    pub fn from_engine(error: EngineError) -> Self {
        JsError(Box::new(Repr::Engine(error)))
    }

    pub fn as_opaque(&self) -> Option<&JsValue> {
        match &*self.0 {
            Repr::Opaque { value, .. } => Some(value),
            _ => None,
        }
    }

    pub fn as_native(&self) -> Option<&JsNativeError> {
        match &*self.0 {
            Repr::Native(error) => Some(error),
            _ => None,
        }
    }

    pub fn as_engine(&self) -> Option<&EngineError> {
        match &*self.0 {
            Repr::Engine(error) => Some(error),
            _ => None,
        }
    }

    pub fn is_catchable(&self) -> bool {
        self.as_engine().is_none()
    }

    /// The value a `catch` sees; `Err` for a stop none does.
    pub fn into_opaque(self, context: &mut Context<'_>) -> JsResult<JsValue> {
        match *self.0 {
            Repr::Native(error) => Ok(error.into_opaque(context).into()),
            Repr::Opaque { value, .. } => Ok(value),
            Repr::Engine(_) => Err(self),
        }
    }

    /// The native error an error object stands for.
    pub fn try_native(&self, context: &mut Context<'_>) -> Result<JsNativeError, TryNativeError> {
        match &*self.0 {
            Repr::Native(error) => Ok(error.clone()),
            Repr::Engine(_) => Err(TryNativeError),
            Repr::Opaque { value, .. } => {
                let object = value.as_object().ok_or(TryNativeError)?;
                let id = context.object(&object).map_err(|_| TryNativeError)?;
                if !context.cx().is_error(oxide_core::Value::object(id)) {
                    return Err(TryNativeError);
                }
                let summary = context.summary(id);
                let kind = summary
                    .name
                    .as_deref()
                    .and_then(JsNativeErrorKind::from_name)
                    .ok_or(TryNativeError)?;
                Ok(JsNativeError::new(kind).with_message(summary.message.unwrap_or_default()))
            }
        }
    }
}

/// The thrown value is not an error the language defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TryNativeError;

impl fmt::Display for TryNativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a native error")
    }
}

impl std::error::Error for TryNativeError {}

impl fmt::Display for JsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.0 {
            Repr::Native(error) => error.fmt(f),
            Repr::Opaque {
                shown: Some(shown), ..
            } => f.write_str(shown),
            Repr::Opaque { value, .. } => value.display().fmt(f),
            Repr::Engine(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for JsError {}

impl PartialEq for JsError {
    fn eq(&self, other: &Self) -> bool {
        match (&*self.0, &*other.0) {
            (Repr::Native(a), Repr::Native(b)) => a == b,
            (Repr::Opaque { value: a, .. }, Repr::Opaque { value: b, .. }) => a == b,
            (Repr::Engine(a), Repr::Engine(b)) => a == b,
            _ => false,
        }
    }
}

impl From<JsNativeError> for JsError {
    fn from(error: JsNativeError) -> Self {
        JsError::from_native(error)
    }
}

impl From<EngineError> for JsError {
    fn from(error: EngineError) -> Self {
        JsError::from_engine(error)
    }
}

impl From<RuntimeLimitError> for JsError {
    fn from(error: RuntimeLimitError) -> Self {
        JsError::from_engine(EngineError::RuntimeLimit(error))
    }
}

impl From<PanicError> for JsError {
    fn from(error: PanicError) -> Self {
        JsError::from_engine(EngineError::Panic(error.0))
    }
}

impl Finalize for JsError {}

impl Trace for JsError {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if let Repr::Opaque { value, .. } = &*self.0 {
            value.trace(tracer);
        }
    }

    fn run_finalizer(&self) {}
}

impl Context<'_> {
    /// The error of a throw that left the engine.
    #[cold]
    pub(crate) fn thrown(&mut self, thrown: oxide_core::Throw) -> JsError {
        if self.cx().is_interrupted() {
            return self.interrupted();
        }
        let shown = self.describe(thrown.0);
        let value = self.lift(thrown.0);
        JsError(Box::new(Repr::Opaque {
            value,
            shown: Some(shown),
        }))
    }

    /// The error whose value is `value`, with the text of an error object.
    /// [`JsError::from_opaque`] has no context to read that from.
    pub fn error_of(&mut self, value: JsValue) -> JsError {
        let shown = Some(self.text_of(&value));
        JsError(Box::new(Repr::Opaque { value, shown }))
    }

    /// What a developer is shown of `value`: `name: message` and where, for an
    /// error object. Runs no script.
    pub fn text_of(&mut self, value: &JsValue) -> Rc<str> {
        let mark = self.cx().heap_mut().roots().mark();
        let text = match self.lower(value) {
            Ok(value) => self.describe(value),
            Err(_) => value.display().to_string().into(),
        };
        self.cx().heap_mut().roots().truncate(mark);
        text
    }

    /// [`Context::text_of`] for an error object, `None` for any other value.
    pub fn error_text(&mut self, value: &JsValue) -> Option<Rc<str>> {
        let mark = self.cx().heap_mut().roots().mark();
        let text = match self.lower(value) {
            Ok(value) if self.cx().is_error(value) => Some(self.describe(value)),
            _ => None,
        };
        self.cx().heap_mut().roots().truncate(mark);
        text
    }

    /// The error of a full heap.
    #[cold]
    pub(crate) fn heap_error(&mut self, _: oxide_core::HeapError) -> JsError {
        let error = self.cx().intrinsic(oxide_core::Intrinsic::OutOfMemoryError);
        self.thrown(oxide_core::Throw(oxide_core::Value::object(error)))
    }

    /// `name: message` and where, for an error object; the value otherwise.
    /// Runs no script.
    fn describe(&mut self, value: oxide_core::Value) -> Rc<str> {
        let Some(object) = value.as_object() else {
            return self.lift(value).display().to_string().into();
        };
        if !self.cx().is_error(value) {
            return self.lift(value).display().to_string().into();
        }
        let summary = self.summary(object);
        let mut text = summary.name.unwrap_or_else(|| "Error".into());
        if let Some(message) = summary.message.filter(|message| !message.is_empty()) {
            text.push_str(": ");
            text.push_str(&message);
        }
        if let Some(stack) = summary.stack.filter(|stack| !stack.is_empty()) {
            text.push('\n');
            text.push_str(stack.trim_end());
        }
        text.into()
    }

    /// The throw of `error`, for the engine.
    #[cold]
    pub(crate) fn raise(&mut self, error: JsError) -> oxide_core::Throw {
        if let Repr::Engine(stop) = &*error.0 {
            self.stop(stop.clone());
            return self.cx().interrupt();
        }
        let value = error.into_opaque(self).unwrap_or_default();
        match self.lower(&value) {
            Ok(value) => oxide_core::Throw(value),
            Err(_) => {
                let error = self.cx().intrinsic(oxide_core::Intrinsic::OutOfMemoryError);
                oxide_core::Throw(oxide_core::Value::object(error))
            }
        }
    }
}
