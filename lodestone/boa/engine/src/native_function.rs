//! Rust functions JavaScript can call.

use std::any::Any;
use std::cell::Ref;
use std::fmt;
use std::rc::Rc;

use boa_gc::{Finalize, Trace, Tracer, Visits};
use oxide_core::heap::HeapError;
use oxide_core::vm::native::HostFn;
use oxide_core::{ObjectClass, ObjectId, Value};

use crate::builtins_js::JsFunction;
use crate::context::{Cx, State};
use crate::object::{
    FunctionRecipe, JsData, JsObject, NativeObject, host_datum, host_ref, read_datum,
};
use crate::realm::Realm;
use crate::{Context, JsResult, JsString, JsValue};

/// `(this, arguments, context) -> result`.
pub type NativeFunctionPointer = fn(&JsValue, &[JsValue], &mut Context<'_>) -> JsResult<JsValue>;

type Closure = dyn Fn(&JsValue, &[JsValue], &mut Context<'_>) -> JsResult<JsValue>;
type ClosureWithCaptures =
    dyn Fn(&JsValue, &[JsValue], &dyn Any, &mut Context<'_>) -> JsResult<JsValue>;

/// The class of functions written in Rust.
#[derive(Debug, Trace, Finalize)]
pub struct NativeFunctionObject;

impl JsData for NativeFunctionObject {
    fn class() -> Option<ObjectClass> {
        Some(ObjectClass::NativeFunction)
    }
}

/// Values a closure owns, which the collector sees.
trait Captures {
    fn as_any(&self) -> &dyn Any;
    fn trace_captures(&self, tracer: &mut Tracer<'_, '_>);
}

impl<T: Trace + 'static> Captures for T {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn trace_captures(&self, tracer: &mut Tracer<'_, '_>) {
        self.trace(tracer);
    }
}

struct CapturesBox<T: ?Sized> {
    visits: Visits,
    value: T,
}

#[derive(Clone)]
enum Inner {
    Pointer(NativeFunctionPointer),
    Closure(Rc<Closure>),
    Captures(Rc<ClosureWithCaptures>, Rc<CapturesBox<dyn Captures>>),
    /// The answers of [`NativeFunction::with_quick`], and who gives the
    /// others.
    Quick(Rc<Quick>, Rc<NativeFunction>),
}

type Quick = dyn Fn(&This, Reply<'_, '_>) -> Option<Replied>;

/// The data of the host object a quick function is called on.
pub struct This(Rc<dyn Any>);

impl This {
    pub fn downcast_ref<T: NativeObject + JsData>(&self) -> Option<Ref<'_, T>> {
        host_ref(&*self.0)
    }
}

/// How a quick function answers: with a value the engine has or makes at
/// once, without a [`JsValue`] in between. What cannot be made is `None`.
pub struct Reply<'a, 'cx>(&'a mut oxide_core::NativeCx<'cx>);

/// The answer of a quick function.
pub struct Replied(Value);

impl Reply<'_, '_> {
    pub fn null(self) -> Replied {
        Replied(Value::NULL)
    }

    pub fn bool(self, value: bool) -> Replied {
        Replied(Value::bool(value))
    }

    pub fn int(self, value: i32) -> Replied {
        Replied(Value::int32(value))
    }

    /// `object`, if this context has seen it.
    pub fn object(self, object: &JsObject) -> Option<Replied> {
        object.value_in(self.0.heap()).map(Replied)
    }

    pub fn text(self, text: &str) -> Option<Replied> {
        self.0.new_string(text).ok().map(Replied)
    }
}

/// A Rust function JavaScript can call.
#[derive(Clone)]
pub struct NativeFunction(Inner);

impl fmt::Debug for NativeFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeFunction")
    }
}

impl Finalize for NativeFunction {}

impl Trace for NativeFunction {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if let Inner::Captures(_, captures) = &self.0
            && captures.visits.enter(tracer, Rc::strong_count(captures))
        {
            captures.value.trace_captures(tracer);
        }
    }

    fn run_finalizer(&self) {}
}

impl NativeFunction {
    pub fn from_fn_ptr(function: NativeFunctionPointer) -> Self {
        NativeFunction(Inner::Pointer(function))
    }

    pub fn from_copy_closure<F>(closure: F) -> Self
    where
        F: Fn(&JsValue, &[JsValue], &mut Context<'_>) -> JsResult<JsValue> + Copy + 'static,
    {
        NativeFunction(Inner::Closure(Rc::new(closure)))
    }

    /// A closure that owns values the collector must see: those in
    /// `captures` do not keep themselves alive.
    pub fn from_copy_closure_with_captures<F, T>(closure: F, captures: T) -> Self
    where
        F: Fn(&JsValue, &[JsValue], &T, &mut Context<'_>) -> JsResult<JsValue> + Copy + 'static,
        T: Trace + 'static,
    {
        let call: Rc<ClosureWithCaptures> = Rc::new(move |this, args, captures, context| {
            let captures = captures
                .downcast_ref::<T>()
                .expect("the closure's captures");
            closure(this, args, captures, context)
        });
        let captures: Rc<CapturesBox<dyn Captures>> = Rc::new(CapturesBox {
            visits: Visits::default(),
            value: captures,
        });
        NativeFunction(Inner::Captures(call, captures))
    }

    /// The function, asking `quick` first when it is called on a host object.
    /// `quick` sees neither arguments nor a context: it is for getters that
    /// mostly answer with something that is there. It runs no script, and
    /// where it answers, it answers as the function does. The function must
    /// not have captures.
    pub fn with_quick<F>(self, quick: F) -> Self
    where
        F: Fn(&This, Reply<'_, '_>) -> Option<Replied> + Copy + 'static,
    {
        debug_assert!(!matches!(self.0, Inner::Captures(..)));
        NativeFunction(Inner::Quick(Rc::new(quick), Rc::new(self)))
    }

    pub fn call(
        &self,
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        match &self.0 {
            Inner::Quick(_, function) => function.call(this, args, context),
            Inner::Pointer(function) => function(this, args, context),
            Inner::Closure(function) => function(this, args, context),
            Inner::Captures(function, captures) => {
                function(this, args, captures.value.as_any(), context)
            }
        }
    }

    pub fn to_js_function(self, _: &Realm) -> JsFunction {
        JsFunction::from_native(FunctionRecipe {
            function: self,
            name: JsString::default(),
            length: 0,
            constructor: false,
        })
    }
}

/// A host function whose context was released has nothing left to work with.
#[cold]
pub(crate) fn retired(context: &mut Context<'_>) -> oxide_core::Throw {
    let error = crate::JsNativeError::typ().with_message("the document of this function is gone");
    context.raise(error.into())
}

/// Runs `call` with the call's receiver and arguments, and gives the engine
/// its result.
fn enter(
    state: &Rc<State>,
    cx: &mut oxide_core::NativeCx<'_>,
    site: oxide_core::vm::native::NativeCall,
    call: impl FnOnce(&JsValue, &[JsValue], &mut Context<'_>) -> JsResult<JsValue>,
) -> Result<Value, oxide_core::Throw> {
    let mut context = Context::new_native(Cx::Native(cx.reborrow()), state);
    context.announce();
    if state.retired.get() {
        return Err(retired(&mut context));
    }
    // As Boa, a constructor receives `new.target` as `this`.
    let this = if site.is_construct() {
        site.new_target()
    } else {
        site.this(cx_of(&mut context))
    };
    let this = context.lift(this);
    let result = match site.argc() {
        0 => call(&this, &[], &mut context),
        1 => {
            let args = [context.lift_argument(site, 0)];
            call(&this, &args, &mut context)
        }
        2 => {
            let args = [
                context.lift_argument(site, 0),
                context.lift_argument(site, 1),
            ];
            call(&this, &args, &mut context)
        }
        count => {
            let args: Vec<JsValue> = (0..count)
                .map(|index| context.lift_argument(site, index))
                .collect();
            call(&this, &args, &mut context)
        }
    };
    context.finish(result)
}

fn cx_of<'c>(context: &'c mut Context<'_>) -> &'c oxide_core::NativeCx<'c> {
    match &mut context.cx {
        Cx::Native(cx) => cx,
        Cx::Owned(_) | Cx::Away => unreachable!("a host call's context"),
    }
}

impl Context<'_> {
    fn lift_argument(&mut self, site: oxide_core::vm::native::NativeCall, index: usize) -> JsValue {
        let value = site.arg(cx_of(self), index);
        self.lift(value)
    }

    /// Hands the engine what a host function returned.
    pub(crate) fn finish(&mut self, result: JsResult<JsValue>) -> Result<Value, oxide_core::Throw> {
        match result.and_then(|value| self.lower(&value)) {
            Ok(value) => Ok(value),
            Err(error) => Err(self.raise(error)),
        }
    }

    pub(crate) fn make_function(&mut self, recipe: &FunctionRecipe) -> Result<ObjectId, HeapError> {
        let state = Rc::clone(&self.state);
        let name = recipe.name.to_std_string_lossy();
        let length = u32::try_from(recipe.length).unwrap_or(u32::MAX);
        let constructor = recipe.constructor;
        match &recipe.function.0 {
            Inner::Pointer(function) => {
                let function = *function;
                let body: Rc<HostFn> = Rc::new(move |cx, site| enter(&state, cx, site, function));
                self.cx()
                    .new_host_function(&name, length, constructor, &[], body)
            }
            Inner::Closure(function) => {
                let function = Rc::clone(function);
                let body: Rc<HostFn> =
                    Rc::new(move |cx, site| enter(&state, cx, site, |t, a, c| function(t, a, c)));
                self.cx()
                    .new_host_function(&name, length, constructor, &[], body)
            }
            Inner::Quick(quick, function) => {
                let (quick, function) = (Rc::clone(quick), Rc::clone(function));
                let body: Rc<HostFn> = Rc::new(move |cx, site| {
                    if !site.is_construct()
                        && let Some(object) = site.this(cx).as_object()
                        && let Some(data) = cx.host_data(object)
                        && !cx.heap().has_news()
                        && let Some(replied) = quick(&This(data), Reply(cx))
                    {
                        return Ok(replied.0);
                    }
                    enter(&state, cx, site, |t, a, c| function.call(t, a, c))
                });
                self.cx()
                    .new_host_function(&name, length, constructor, &[], body)
            }
            Inner::Captures(..) => {
                // The function object owns the captures through an object of
                // its own, which the collector traces; the body only borrows
                // them.
                let (datum, trace) = host_datum(recipe.function.clone());
                let weak = Rc::downgrade(&datum);
                let mut cx = self.cx();
                let owner = Value::object(cx.new_traced_object(None, datum, trace)?);
                let mark = cx.heap_mut().roots().mark();
                cx.heap_mut().roots().push(owner);
                let body: Rc<HostFn> = Rc::new(move |cx, site| {
                    let datum = weak.upgrade().expect("a live function's captures");
                    let function = read_datum(&*datum, NativeFunction::clone)
                        .expect("a live function's captures");
                    drop(datum);
                    enter(&state, cx, site, |this, args, context| {
                        function.call(this, args, context)
                    })
                });
                let made = cx.new_host_function(&name, length, constructor, &[owner], body);
                cx.heap_mut().roots().truncate(mark);
                made
            }
        }
    }
}

/// The function object of `function`, for the builders.
pub(crate) fn function_object(
    function: NativeFunction,
    name: JsString,
    length: usize,
    constructor: bool,
) -> JsObject {
    JsObject::from_function(FunctionRecipe {
        function,
        name,
        length,
        constructor,
    })
}
