//! Proxies that Rust answers for. Boa has none: there a DOM list is a proxy
//! with a function per trap, and each read of an element is a call.

use std::any::Any;
use std::cell::Ref;
use std::rc::Rc;

use oxide_core::vm::native::{HostAnswer, HostTraps as CoreTraps};
use oxide_core::{ObjectId, PropertyKey as CoreKey, Throw, Value};

use crate::context::{Cx, State};
use crate::object::{NativeObject, host_ref};
use crate::property::PropertyKey;
use crate::{Context, JsData, JsObject, JsResult, JsValue};

/// The target of the proxy asked: its data at once, the object on demand.
pub struct Target {
    object: ObjectId,
    data: Option<Rc<dyn Any>>,
}

impl Target {
    pub fn downcast_ref<T: NativeObject + JsData>(&self) -> Option<Ref<'_, T>> {
        host_ref(self.data.as_deref()?)
    }

    pub fn object(&self, context: &Context<'_>) -> JsObject {
        context.lift_object(self.object)
    }
}

/// What [`HostTraps::get`] found.
#[derive(Debug)]
pub enum Answer {
    Value(JsValue),
    /// The target's own `[[Get]]` answers, with the proxy as receiver.
    Target,
    /// The `get` property of the handler answers.
    Trap,
}

/// What a proxy answers before the traps of its handler are asked. Only
/// asked when the proxy itself is the receiver, and trusted with the
/// invariants of the language: a target that these properties are on must
/// not be frozen.
pub trait HostTraps: 'static {
    fn get(
        &self,
        target: &Target,
        key: &PropertyKey,
        context: &mut Context<'_>,
    ) -> JsResult<Answer>;

    /// Whether the write was done; `None` leaves it to the handler's `set`.
    fn set(
        &self,
        target: &Target,
        key: &PropertyKey,
        value: &JsValue,
        context: &mut Context<'_>,
    ) -> JsResult<Option<bool>> {
        let _ = (target, key, value, context);
        Ok(None)
    }

    /// The object that the proxy is but a name for now, as a `WindowProxy` is
    /// for a document's window. It answers for the proxy in everything; the
    /// target and the rest of the handler are not asked. `context` is that of
    /// the script that asks, and the answer may depend on it.
    fn stands_for(&self, context: &mut Context<'_>) -> JsResult<Option<JsObject>> {
        let _ = context;
        Ok(None)
    }

    /// Whether [`HostTraps::stands_for`] ever answers.
    fn is_name(&self) -> bool {
        false
    }
}

struct Bridge {
    state: Rc<State>,
    is_name: bool,
    traps: Rc<dyn HostTraps>,
}

impl CoreTraps for Bridge {
    fn get(
        &self,
        cx: &mut oxide_core::NativeCx<'_>,
        target: ObjectId,
        key: CoreKey,
    ) -> Result<HostAnswer, Throw> {
        self.enter(cx, |context| self.answer(target, key, context))
    }

    fn set(
        &self,
        cx: &mut oxide_core::NativeCx<'_>,
        target: ObjectId,
        key: CoreKey,
        value: Value,
    ) -> Result<Option<bool>, Throw> {
        self.enter(cx, |context| {
            let target = context.target(target);
            let key = context.lift_key(key);
            let value = context.lift(value);
            let done = self.traps.set(&target, &key, &value, context);
            done.map_err(|error| context.raise(error))
        })
    }

    fn stands_for(&self, cx: &mut oxide_core::NativeCx<'_>) -> Result<Option<ObjectId>, Throw> {
        if !self.is_name {
            return Ok(None);
        }
        let group = self.state.group.upgrade().expect("a live engine");
        let state = group.state(cx.running_realm());
        let mut context = Context::new_native(Cx::Native(cx.reborrow()), &state);
        context.announce();
        let object = match self.traps.stands_for(&mut context) {
            Ok(Some(object)) => context.object(&object).map(Some),
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        object.map_err(|error| context.raise(error))
    }
}

impl Bridge {
    /// Script of any realm may have asked; the answer is of the handler's.
    fn enter<R>(
        &self,
        cx: &mut oxide_core::NativeCx<'_>,
        run: impl FnOnce(&mut Context<'_>) -> R,
    ) -> R {
        let realm = self.state.realm;
        let run = |cx: &mut oxide_core::NativeCx<'_>| {
            let mut context = Context::new_native(Cx::Native(cx.reborrow()), &self.state);
            context.announce();
            run(&mut context)
        };
        if cx.running_realm() == realm {
            return run(cx);
        }
        cx.in_realm(realm, run)
    }

    fn answer(
        &self,
        target: ObjectId,
        key: CoreKey,
        context: &mut Context<'_>,
    ) -> Result<HostAnswer, Throw> {
        let target = context.target(target);
        let key = context.lift_key(key);
        let answer = match self.traps.get(&target, &key, context) {
            Ok(Answer::Value(value)) => context.lower(&value).map(HostAnswer::Value),
            Ok(Answer::Target) => Ok(HostAnswer::Target),
            Ok(Answer::Trap) => Ok(HostAnswer::Trap),
            Err(error) => Err(error),
        };
        answer.map_err(|error| context.raise(error))
    }
}

impl Context<'_> {
    /// A handler for proxies that ask `traps` first, then what is defined on
    /// it.
    pub fn host_handler(&mut self, traps: Rc<dyn HostTraps>) -> JsResult<JsObject> {
        let bridge = Rc::new(Bridge {
            state: Rc::clone(&self.state),
            is_name: traps.is_name(),
            traps,
        });
        let made = self.cx().new_host_handler(bridge);
        let handler = made.map_err(|error| self.heap_error(error))?;
        Ok(self.lift_object(handler))
    }

    fn target(&self, object: ObjectId) -> Target {
        Target {
            object,
            data: self.heap_ref().host_data(object),
        }
    }

    /// The data of `object` as a [`Target`]'s, whatever the object is.
    pub fn host_object(&mut self, object: &JsObject) -> JsResult<Target> {
        let object = self.object(object)?;
        Ok(self.target(object))
    }

    /// A proxy of `target` with `handler`.
    pub fn host_proxy(&mut self, target: &JsObject, handler: &JsObject) -> JsResult<JsObject> {
        let (target, handler) = (self.object(target)?, self.object(handler)?);
        let made = self.cx().new_proxy(target, handler);
        let proxy = made.map_err(|thrown| self.thrown(thrown))?;
        Ok(self.lift_object(proxy))
    }

    /// What `object` stands for, if it is a proxy whose handler says so
    /// ([`HostTraps::stands_for`]).
    pub fn stands_for(&mut self, object: &JsObject) -> JsResult<Option<JsObject>> {
        let object = self.object(object)?;
        let found = self.cx().stands_for(object);
        let found = found.map_err(|thrown| self.thrown(thrown))?;
        Ok(found.map(|object| self.lift_object(object)))
    }

    /// The target of `object`, if it is a proxy whose handler is a
    /// [`Context::host_handler`]. No script can make one, or sees this.
    pub fn host_target(&mut self, object: &JsObject) -> Option<Target> {
        let object = self.object(object).ok()?;
        let target = self.cx().host_proxy_target(object)?;
        Some(self.target(target))
    }
}
