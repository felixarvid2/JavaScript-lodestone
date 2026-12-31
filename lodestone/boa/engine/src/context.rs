//! The context: a runtime between calls, or its view inside a host function.
//!
//! Boa's `Context` owns the engine everywhere. Here a host function borrows
//! the running engine, so `Context` has a lifetime: signatures with
//! `&mut Context` need no change, a field is a `Context<'static>`. What
//! belongs to the context and not to the engine is the shared [`State`].

use std::any::{Any, TypeId};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Instant;

use oxide_core::heap::Heap;
use oxide_core::heap::string::{Latin1, StringRepr, UnitSlice};
use oxide_core::value::Kind;
use oxide_core::vm::INTERRUPT_INTERVAL;
use oxide_core::{NativeCx, RealmId, Rooted, Runtime, RuntimeOptions, Throw, Value};

use crate::builtins::promise::{OperationType, Promise};
use crate::error::{EngineError, RuntimeLimitError};
use crate::intrinsics::{Intrinsics, Originals, StandardConstructor};
use crate::job::{Job, JobCallback, JobExecutor, SimpleJobExecutor};
use crate::module::{IdleModuleLoader, Module, ModuleLoader};
use crate::native_function::{NativeFunction, function_object};
use crate::object::JsObject;
use crate::property::{Attribute, PropertyDescriptor, PropertyKey};
use crate::realm::Realm;
use crate::string::Units;
use crate::value::{JsBigInt, JsSymbol, JsVariant, SymbolRepr, immediate};
use crate::{JsError, JsNativeError, JsResult, JsString, JsValue};

type DataMap = IdMap<TypeId, Rc<dyn Any>>;

/// A map by a number the program chose: a type's identity, itself a hash, or
/// a realm's number. Host functions look their data up at every call, which
/// the standard map's keyed hash would make most of.
pub(crate) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

#[derive(Default)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(u64::from(number));
    }

    #[inline]
    fn write_u64(&mut self, number: u64) {
        // The map takes bits from both ends.
        self.0 = (self.0.rotate_left(5) ^ number).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// How far a script may go.
pub struct RuntimeLimits {
    loop_iterations: Cell<u64>,
    recursion: Cell<usize>,
    native_recursion: Cell<usize>,
    stack: Cell<usize>,
}

/// What stops a running script, asked for while it runs.
pub(crate) struct Watch {
    deadline: Cell<Option<Instant>>,
    limits: RuntimeLimits,
    /// Loop back-edges and calls since the outermost entry.
    iterations: Cell<u64>,
    /// Why the script is being stopped.
    stop: RefCell<Option<EngineError>>,
}

/// From how many units on a wide string is kept for the embedder's next use of
/// it, and how many are.
const LONG_WIDE: usize = 1024;
const WIDE_KEPT: usize = 4;

/// The contexts of one engine: the one it was built with, and those that
/// [`Context::create_realm`] added.
pub(crate) struct Group {
    /// By the number of the realm.
    pub states: RefCell<IdMap<RealmId, Rc<State>>>,
}

impl Group {
    pub fn state(&self, realm: RealmId) -> Rc<State> {
        Rc::clone(&self.states.borrow()[&realm])
    }
}

/// What a context and its host functions share. There is one per realm.
pub(crate) struct State {
    pub realm: RealmId,
    /// The engine's hooks own the group.
    pub group: Weak<Group>,
    data: RefCell<Rc<DataMap>>,
    /// The registered native classes, by their Rust type.
    pub classes: RefCell<IdMap<TypeId, StandardConstructor>>,
    pub hooks: Rc<dyn HostHooks>,
    pub executor: Rc<dyn JobExecutor>,
    pub loader: Rc<dyn ModuleLoader>,
    pub(crate) objects: OnceCell<Originals>,
    watch: Rc<Watch>,
    /// The long wide strings the embedder passed last, and the heap's strings
    /// of them: one it passes again is not another copy.
    wide: RefCell<Vec<(Rc<[u16]>, Rooted)>>,
    /// The files of the frames that ran when what a hook hears of happened.
    pub past_stack: RefCell<Option<Vec<Option<String>>>>,
    /// The modules by path, for `import()`.
    pub modules: RefCell<HashMap<PathBuf, Module>>,
}

impl State {
    pub fn objects(&self) -> &Originals {
        self.objects.get().expect("a built context")
    }
}

pub(crate) enum Cx<'a> {
    Owned(Box<Runtime>),
    Native(NativeCx<'a>),
    /// Another context of the engine has it ([`Context::take_engine`]).
    Away,
}

const AWAY: &str = "the engine is with another context";

/// A JavaScript context.
pub struct Context<'a> {
    pub(crate) cx: Cx<'a>,
    pub(crate) state: Rc<State>,
    /// The data map as of the last operation: what [`Context::get_data`]
    /// lends. Only an operation through `&mut self` can change the map.
    data: OnceCell<Rc<DataMap>>,
    realm: Realm,
}

/// One of an engine's contexts, to run something in with
/// [`Context::in_realm`]. It does not keep the engine.
#[derive(Clone)]
pub struct RealmHandle(Weak<State>);

impl std::fmt::Debug for RealmHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RealmHandle")
    }
}

impl std::fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Context")
    }
}

impl Default for Context<'static> {
    fn default() -> Self {
        ContextBuilder::new()
            .build()
            .expect("a default context builds")
    }
}

/// The hooks an embedder can take over.
pub trait HostHooks {
    /// `HostMakeJobCallback`: what to remember of the registration of
    /// `callback` with a promise. In place of Boa's `make_job_callback`.
    fn register_job_callback(
        &self,
        _callback: &JobCallback,
        _context: &mut Context<'_>,
    ) -> Option<Rc<dyn Any>> {
        None
    }

    /// The host's part of `HostCallJobCallback`: `callback` is called next.
    /// Only for one that [`Self::register_job_callback`] remembers something
    /// of. In place of Boa's `call_job_callback`.
    fn enter_job_callback(
        &self,
        _callback: &JobCallback,
        _registered: &dyn Any,
        _context: &mut Context<'_>,
    ) {
    }

    /// `HostPromiseRejectionTracker`.
    fn promise_rejection_tracker(
        &self,
        _promise: &JsObject<Promise>,
        _operation: OperationType,
        _context: &mut Context<'_>,
    ) {
    }

    /// How `Error.prototype.stack` shows the source path `path`: another name,
    /// and whether the position follows it. Not in Boa.
    fn shown_path(&self, _path: &str) -> Option<(String, bool)> {
        None
    }

    /// `HostEnsureCanCompileStrings`.
    fn ensure_can_compile_strings(
        &self,
        _realm: Realm,
        _parameters: &[JsString],
        _body: &JsString,
        _direct: bool,
        _context: &mut Context<'_>,
    ) -> JsResult<()> {
        Ok(())
    }

    /// `HostGetCodeForEval`: the text `eval` runs for the object `argument`;
    /// with `None` it returns the object. Not in Boa.
    fn code_for_eval(
        &self,
        _argument: &JsValue,
        _context: &mut Context<'_>,
    ) -> JsResult<Option<JsString>> {
        Ok(None)
    }
}

/// Boa's defaults.
#[derive(Clone, Copy, Debug)]
pub struct DefaultHooks;

impl HostHooks for DefaultHooks {}

/// Builds a [`Context`].
#[derive(Default)]
pub struct ContextBuilder {
    hooks: Option<Rc<dyn HostHooks>>,
    executor: Option<Rc<dyn JobExecutor>>,
    loader: Option<Rc<dyn ModuleLoader>>,
    can_block: bool,
}

impl ContextBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn host_hooks<H: HostHooks + 'static>(mut self, hooks: Rc<H>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub fn job_executor<Q: JobExecutor + 'static>(mut self, executor: Rc<Q>) -> Self {
        self.executor = Some(executor);
        self
    }

    pub fn module_loader<M: ModuleLoader + 'static>(mut self, loader: Rc<M>) -> Self {
        self.loader = Some(loader);
        self
    }

    pub const fn can_block(mut self, can_block: bool) -> Self {
        self.can_block = can_block;
        self
    }

    pub fn build(self) -> JsResult<Context<'static>> {
        let watch = Rc::new(Watch {
            deadline: Cell::new(None),
            limits: RuntimeLimits {
                loop_iterations: Cell::new(u64::MAX),
                recursion: Cell::new(usize::MAX),
                native_recursion: Cell::new(usize::MAX),
                stack: Cell::new(usize::MAX),
            },
            iterations: Cell::new(0),
            stop: RefCell::new(None),
        });
        let host = crate::host::SystemHost::new(Rc::clone(&watch));
        // A page's own builtins and first scripts take more than the default
        // heap: collecting on the way there frees next to nothing.
        let options = RuntimeOptions {
            min_heap: 4 << 20,
            ..RuntimeOptions::default()
        };
        let mut runtime = Runtime::with_host(options, Box::new(host))
            .map_err(|error| JsNativeError::range().with_message(error.to_string()))?;
        quickjs_oxide::engine::api::embedder::install(&mut runtime);
        runtime.set_can_block(self.can_block);
        let group = Rc::new(Group {
            states: RefCell::default(),
        });
        crate::host::install(&mut runtime, &group);
        let state = self.state(RealmId::MAIN, &group, watch);
        let mut context = Context {
            cx: Cx::Owned(Box::new(runtime)),
            state,
            data: OnceCell::new(),
            realm: Realm::default(),
        };
        context.set_up_realm()?;
        Ok(context)
    }

    fn state(self, realm: RealmId, group: &Rc<Group>, watch: Rc<Watch>) -> Rc<State> {
        let state = Rc::new(State {
            realm,
            group: Rc::downgrade(group),
            data: RefCell::default(),
            classes: RefCell::default(),
            hooks: self.hooks.unwrap_or_else(|| Rc::new(DefaultHooks)),
            executor: self
                .executor
                .unwrap_or_else(|| Rc::new(SimpleJobExecutor::new())),
            loader: self.loader.unwrap_or_else(|| Rc::new(IdleModuleLoader)),
            objects: OnceCell::new(),
            modules: RefCell::default(),
            past_stack: RefCell::default(),
            wide: RefCell::default(),
            watch,
        });
        group.states.borrow_mut().insert(realm, Rc::clone(&state));
        state
    }
}

impl Context<'_> {
    /// Makes the fresh global object as Boa has it, and notes the builtins
    /// that the embedder uses whatever a page does to them.
    fn set_up_realm(&mut self) -> JsResult<()> {
        let context = self;
        let global = context.global_object();
        // Boa's global object has no tag of its own: an embedder's prototype
        // chain (`Window`) names it.
        global.delete_property_or_throw(JsSymbol::to_string_tag(), context)?;
        let mut member = |object: &JsObject, name: &'static str| {
            let value = object.get(JsString::from_static(name), context)?;
            value.as_object().ok_or_else(|| {
                JsError::from(JsNativeError::typ().with_message("a missing builtin"))
            })
        };
        let weak_map = member(&global, "WeakMap")?;
        let prototype = member(&weak_map, "prototype")?;
        let regexp = member(&global, "RegExp")?;
        let regexp = member(&regexp, "prototype")?;
        let objects = Originals {
            error: member(&global, "Error")?,
            reflect: member(&global, "Reflect")?,
            proxy: member(&global, "Proxy")?,
            parse_int: member(&global, "parseInt")?,
            parse_float: member(&global, "parseFloat")?,
            regexp_exec: member(&regexp, "exec")?,
            weak_map: weak_map.clone(),
            weak_map_methods: [
                member(&prototype, "get")?,
                member(&prototype, "set")?,
                member(&prototype, "has")?,
                member(&prototype, "delete")?,
            ],
        };
        let _ = context.state.objects.set(objects);
        Ok(())
    }

    /// A context more in this one's engine: a global object and builtins of
    /// its own, and its own host data, hooks and modules as `builder` has
    /// them, over the same heap. Objects can go from one to the other. The
    /// limits, the deadline and the queue of jobs are those of the engine. Not
    /// in Boa.
    ///
    /// A script of one can keep the other's thread; that is why only pages
    /// that may reach each other should share an engine.
    pub fn create_realm(&mut self, mut builder: ContextBuilder) -> JsResult<RealmHandle> {
        let group = self.state.group.upgrade().expect("a live engine");
        self.bury_states(&group);
        builder.executor = Some(Rc::clone(&self.state.executor));
        let realm = self.cx().create_realm();
        let realm = realm.map_err(|error| self.heap_error(error))?;
        let state = builder.state(realm, &group, Rc::clone(&self.state.watch));
        let handle = RealmHandle(Rc::downgrade(&state));
        self.enter_state(&state, |context| context.set_up_realm())?;
        Ok(handle)
    }

    /// The context of `handle` as one the host can own, like the one the
    /// engine was built with. It can do nothing until it is given the engine
    /// ([`Context::set_engine`]). `None` if the context is gone.
    pub fn of_realm(handle: &RealmHandle) -> Option<Context<'static>> {
        Some(Context {
            cx: Cx::Away,
            state: handle.0.upgrade()?,
            data: OnceCell::new(),
            realm: Realm::default(),
        })
    }

    /// Whether this context can run something: it has the engine, or is the
    /// one of a host function.
    pub fn has_engine(&self) -> bool {
        !matches!(self.cx, Cx::Away)
    }

    /// This context, for [`Context::in_realm`].
    pub fn realm_handle(&self) -> RealmHandle {
        RealmHandle(Rc::downgrade(&self.state))
    }

    /// Whether this is the context of `handle`.
    pub fn is_realm(&self, handle: &RealmHandle) -> bool {
        std::ptr::eq(Rc::as_ptr(&self.state), handle.0.as_ptr())
    }

    /// Runs `run` in another context of the same engine. `None` if `handle`'s
    /// is of another engine, or is gone.
    pub fn in_realm<R>(
        &mut self,
        handle: &RealmHandle,
        run: impl FnOnce(&mut Context<'_>) -> R,
    ) -> Option<R> {
        let state = handle.0.upgrade()?;
        if !Weak::ptr_eq(&state.group, &self.state.group) {
            return None;
        }
        Some(self.enter_state(&state, run))
    }

    /// Lets go of the context that [`Context::create_realm`] added: what is
    /// left of it is collected once nothing reaches one of its functions.
    /// Until then it works as before, with its host data. They go with it, and
    /// so do the objects that the host got while it ran: one the host still
    /// has is refused with a `TypeError`.
    pub fn release_realm(&mut self, handle: &RealmHandle) {
        let Some(state) = handle.0.upgrade() else {
            return;
        };
        let Some(group) = state.group.upgrade() else {
            return;
        };
        if !Weak::ptr_eq(&state.group, &self.state.group) || state.realm == RealmId::MAIN {
            return;
        }
        self.cx().release_realm(state.realm);
        self.bury_states(&group);
    }

    /// Drops what is left of the contexts that were collected.
    fn bury_states(&mut self, group: &Group) {
        let cx = self.cx();
        let (dead, live) = std::mem::take(&mut *group.states.borrow_mut())
            .into_iter()
            .partition(|(realm, _)| !cx.realm_is_alive(*realm));
        *group.states.borrow_mut() = live;
        // Only now: what a context held may run finalizers.
        let dead: IdMap<RealmId, Rc<State>> = dead;
        drop(dead);
    }

    pub(crate) fn enter_state<R>(
        &mut self,
        state: &Rc<State>,
        run: impl FnOnce(&mut Context<'_>) -> R,
    ) -> R {
        let outermost = if let Cx::Owned(runtime) = &mut self.cx {
            quickjs_oxide::engine::api::embedder::enter(runtime);
            true
        } else {
            false
        };
        if outermost {
            state.watch.iterations.set(0);
        }
        let mark = self.cx().heap_mut().roots().mark();
        let result = self.cx().in_realm(state.realm, |cx| {
            let mut context = Context::new_native(Cx::Native(cx.reborrow()), state);
            context.announce();
            let result = run(&mut context);
            context.announce();
            result
        });
        self.cx().heap_mut().roots().truncate(mark);
        if outermost && state.watch.stop.borrow().is_some() {
            // The entry ends here, and what stopped it with it.
            let _ = self.interrupted();
        }
        result
    }
}

/// The engine of a group of contexts, out of any of them.
pub struct Engine(Box<Runtime>, Weak<Group>);

impl Engine {
    /// [`Context::create_realm`], as a context that the host owns and that
    /// has yet to be given the engine.
    pub fn create_context(&mut self, builder: ContextBuilder) -> JsResult<Context<'static>> {
        let handle = self.with_first(|context| context.create_realm(builder))?;
        Ok(Context::of_realm(&handle).expect("the context just made"))
    }

    /// [`Context::release_realm`].
    pub fn release_realm(&mut self, handle: &RealmHandle) {
        self.with_first(|context| context.release_realm(handle));
    }

    fn with_first<R>(&mut self, run: impl FnOnce(&mut Context<'_>) -> R) -> R {
        let Engine(runtime, group) = self;
        let state = group.upgrade().expect("a live engine").state(RealmId::MAIN);
        runtime.native_cx().in_realm(RealmId::MAIN, |cx| {
            run(&mut Context::new_native(Cx::Native(cx.reborrow()), &state))
        })
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Engine")
    }
}

impl Context<'_> {
    /// Takes the engine out of this context, for another one of it. Without,
    /// a context answers with a panic to all but questions about its host
    /// data. `None` if it has none, and for a host function's context, which
    /// cannot part with it.
    pub fn take_engine(&mut self) -> Option<Engine> {
        if !matches!(self.cx, Cx::Owned(_)) {
            return None;
        }
        self.announce();
        if let Some(group) = self.state.group.upgrade()
            && group.states.borrow().len() > 1
        {
            self.bury_states(&group);
        }
        match std::mem::replace(&mut self.cx, Cx::Away) {
            Cx::Owned(runtime) => Some(Engine(runtime, Weak::clone(&self.state.group))),
            _ => unreachable!("just looked at"),
        }
    }
}

impl Context<'static> {
    /// Gives this context its engine back.
    ///
    /// # Panics
    ///
    /// If it has one, or `engine` is that of other contexts.
    pub fn set_engine(&mut self, engine: Engine) {
        let Engine(mut runtime, group) = engine;
        assert!(
            Weak::ptr_eq(&self.state.group, &group),
            "contexts of one engine"
        );
        assert!(!self.has_engine(), "one engine");
        runtime.switch_realm(self.state.realm);
        self.cx = Cx::Owned(runtime);
    }
}

impl Watch {
    /// Polled while a script runs: whether to stop it.
    pub fn poll(&self) -> bool {
        if self.stop.borrow().is_some() {
            return true;
        }
        let iterations = self
            .iterations
            .get()
            .saturating_add(u64::from(INTERRUPT_INTERVAL));
        self.iterations.set(iterations);
        let stop = if iterations > self.limits.loop_iterations.get() {
            EngineError::RuntimeLimit(RuntimeLimitError::LoopIteration)
        } else if self
            .deadline
            .get()
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            EngineError::Interrupted
        } else {
            return false;
        };
        self.stop.replace(Some(stop));
        true
    }
}

impl RuntimeLimits {
    pub fn set_loop_iteration_limit(&self, limit: u64) {
        self.loop_iterations.set(limit);
    }

    pub fn loop_iteration_limit(&self) -> u64 {
        self.loop_iterations.get()
    }

    pub fn set_recursion_limit(&self, limit: usize) {
        self.recursion.set(limit);
    }

    pub fn recursion_limit(&self) -> usize {
        self.recursion.get()
    }

    /// Only stored, not enforced: Boa 0.22's `RuntimeLimits` has no such
    /// limit, and the engine bounds calls from native code into script by the
    /// native stack they use, throwing a catchable `RangeError`.
    pub fn set_native_recursion_limit(&self, limit: usize) {
        self.native_recursion.set(limit);
    }

    pub fn native_recursion_limit(&self) -> usize {
        self.native_recursion.get()
    }

    pub fn set_stack_size_limit(&self, limit: usize) {
        self.stack.set(limit);
    }

    pub fn stack_size_limit(&self) -> usize {
        self.stack.get()
    }
}

impl<'a> Context<'a> {
    pub fn builder() -> ContextBuilder {
        ContextBuilder::new()
    }

    /// The view of `state`'s context, whose realm must be the running one.
    pub(crate) fn new_native(cx: Cx<'a>, state: &Rc<State>) -> Self {
        debug_assert!(match &cx {
            Cx::Owned(runtime) => runtime.current_realm() == state.realm,
            Cx::Native(cx) => cx.running_realm() == state.realm,
            Cx::Away => true,
        });
        Context {
            cx,
            state: Rc::clone(state),
            data: OnceCell::new(),
            realm: Realm::default(),
        }
    }

    /// The same context for a shorter borrow: one to have by value where only
    /// a reference is at hand, as in a host function. Not in Boa.
    pub fn reborrow(&mut self) -> Context<'_> {
        let state = Rc::clone(&self.state);
        Context::new_native(Cx::Native(self.cx()), &state)
    }

    /// The engine, for one operation.
    #[inline]
    pub(crate) fn cx(&mut self) -> NativeCx<'_> {
        self.data.take();
        match &mut self.cx {
            Cx::Owned(runtime) => runtime.native_cx(),
            Cx::Native(cx) => cx.reborrow(),
            Cx::Away => panic!("{AWAY}"),
        }
    }

    pub(crate) fn heap_ref(&self) -> &Heap {
        match &self.cx {
            Cx::Owned(runtime) => runtime.heap(),
            Cx::Native(cx) => cx.heap(),
            Cx::Away => panic!("{AWAY}"),
        }
    }

    pub(crate) fn realm_ref(&self) -> &oxide_core::Realm {
        match &self.cx {
            Cx::Owned(runtime) => runtime.realm(),
            Cx::Native(cx) => cx.realm(),
            Cx::Away => panic!("{AWAY}"),
        }
    }

    /// Runs one operation: what it rooted is let go of at its end.
    pub(crate) fn op<R>(&mut self, run: impl FnOnce(&mut Self) -> JsResult<R>) -> JsResult<R> {
        if let Cx::Owned(runtime) = &mut self.cx {
            quickjs_oxide::engine::api::embedder::enter(runtime);
            self.state.watch.iterations.set(0);
        }
        let mark = self.cx().heap_mut().roots().mark();
        let result = run(self);
        self.cx().heap_mut().roots().truncate(mark);
        self.announce();
        result
    }

    /// Passes on what the engine has queued for its host.
    #[inline]
    pub(crate) fn announce(&mut self) {
        if self.heap_ref().has_news() {
            crate::host::announce(self);
        }
    }

    /// Roots `value` until the running operation ends.
    pub(crate) fn temp(&mut self, value: Value) {
        self.cx().heap_mut().roots().push(value);
    }

    pub(crate) fn lift(&mut self, value: Value) -> JsValue {
        JsValue(match value.kind() {
            Kind::Undefined | Kind::Empty => JsVariant::Undefined,
            Kind::Null => JsVariant::Null,
            Kind::Bool => JsVariant::Boolean(value.as_bool().unwrap_or(false)),
            Kind::Int32 => JsVariant::Integer32(value.as_int32().unwrap_or(0)),
            Kind::Number => JsVariant::Float64(value.as_f64().unwrap_or(f64::NAN)),
            Kind::String => {
                let id = value.as_string().expect("a string");
                let mut cx = self.cx();
                let heap = cx.heap_mut();
                JsVariant::String(match heap.share_latin1(id) {
                    Some(units) => JsString(Units::Latin1(units)),
                    None => {
                        let units: Rc<[u16]> = match heap.string(id).repr().view() {
                            UnitSlice::TwoByte(units) => Rc::from(units),
                            UnitSlice::OneByte(units) => {
                                units.iter().map(|&unit| u16::from(unit)).collect()
                            }
                        };
                        JsString(Units::Utf16(units))
                    }
                })
            }
            Kind::BigInt => {
                let decimal = self.cx().bigint_decimal(value).unwrap_or_default();
                JsVariant::BigInt(JsBigInt(decimal.into()))
            }
            Kind::Symbol => JsVariant::Symbol(self.lift_symbol(value)),
            Kind::Object => {
                JsVariant::Object(self.lift_object(value.as_object().expect("an object")))
            }
        })
    }

    fn lift_symbol(&mut self, value: Value) -> JsSymbol {
        let cx = self.cx();
        if let Some(name) = cx.well_known_symbol_name(value) {
            return JsSymbol(SymbolRepr::WellKnown(name));
        }
        let description = cx
            .symbol_description(value)
            .map(|units| JsString::from(units.as_slice()));
        JsSymbol(SymbolRepr::Heap(cx.root(value), description))
    }

    /// The heap's value of `value`, rooted until the running operation ends:
    /// `value` is often a temporary, gone before the engine takes the value.
    pub(crate) fn lower(&mut self, value: &JsValue) -> JsResult<Value> {
        if let Some(value) = immediate(&value.0) {
            return Ok(value);
        }
        let made = match &value.0 {
            JsVariant::Object(object) => {
                let value = Value::object(self.object(object)?);
                self.temp(value);
                return Ok(value);
            }
            JsVariant::Symbol(JsSymbol(SymbolRepr::Heap(root, _))) => {
                if !root.belongs_to(self.heap_ref().handles()) {
                    return Err(JsNativeError::typ()
                        .with_message("a symbol of another context")
                        .into());
                }
                let value = root.value();
                self.temp(value);
                return Ok(value);
            }
            JsVariant::Symbol(JsSymbol(SymbolRepr::WellKnown(name))) => {
                return Ok(self
                    .cx()
                    .well_known_symbol(name)
                    .expect("a well-known symbol"));
            }
            JsVariant::String(text) => match &text.0 {
                Units::Static(units) => self
                    .cx()
                    .new_string_repr(StringRepr::OneByte(Latin1::Static(units))),
                Units::Latin1(units) => self
                    .cx()
                    .new_string_repr(StringRepr::OneByte(Latin1::Shared(Rc::clone(units)))),
                Units::Utf16(units) if units.len() >= LONG_WIDE => {
                    return self.lower_long_wide(units);
                }
                Units::Utf16(units) => self.cx().new_string_units(units),
            },
            JsVariant::BigInt(value) => match self.cx().new_bigint(&value.0) {
                Some(made) => made,
                None => {
                    return Err(JsNativeError::range()
                        .with_message("a BigInt too large")
                        .into());
                }
            },
            _ => unreachable!("an immediate value"),
        };
        let value = made.map_err(|error| self.heap_error(error))?;
        self.temp(value);
        Ok(value)
    }

    #[inline(never)]
    fn lower_long_wide(&mut self, units: &Rc<[u16]>) -> JsResult<Value> {
        let state = Rc::clone(&self.state);
        let mut wide = state.wide.borrow_mut();
        if let Some(at) = wide.iter().position(|(kept, _)| Rc::ptr_eq(kept, units)) {
            wide[..=at].rotate_right(1);
            let value = wide[0].1.value();
            self.temp(value);
            return Ok(value);
        }
        // Units nobody else holds cannot be passed again.
        wide.retain(|(kept, _)| Rc::strong_count(kept) > 1);
        wide.truncate(WIDE_KEPT - 1);
        let made = self.cx().new_string_units(units);
        let value = made.map_err(|error| self.heap_error(error))?;
        self.temp(value);
        // A string seen once is not worth a root: the embedder that will pass
        // it again still holds it.
        if Rc::strong_count(units) > 1 {
            let root = self.cx().root(value);
            wide.insert(0, (Rc::clone(units), root));
        }
        Ok(value)
    }

    pub(crate) fn lower_all(&mut self, values: &[JsValue]) -> JsResult<Vec<Value>> {
        values.iter().map(|value| self.lower(value)).collect()
    }

    pub(crate) fn lift_result(&mut self, result: Result<Value, Throw>) -> JsResult<JsValue> {
        match result {
            Ok(value) => Ok(self.lift(value)),
            Err(thrown) => Err(self.thrown(thrown)),
        }
    }

    pub(crate) fn lift_object_result(
        &mut self,
        result: Result<oxide_core::ObjectId, Throw>,
    ) -> JsResult<JsObject> {
        match result {
            Ok(object) => Ok(self.lift_object(object)),
            Err(thrown) => Err(self.thrown(thrown)),
        }
    }

    /// The outcome of an operation that answers `false` when refused.
    pub(crate) fn checked(
        &mut self,
        result: Result<bool, Throw>,
        throw: bool,
        refusal: &'static str,
    ) -> JsResult<bool> {
        match result {
            Ok(false) if throw => Err(JsNativeError::typ().with_message(refusal).into()),
            Ok(done) => Ok(done),
            Err(thrown) => Err(self.thrown(thrown)),
        }
    }

    /// The name, message and stack of an error object, without running
    /// script.
    pub(crate) fn summary(&mut self, object: oxide_core::ObjectId) -> oxide_core::ThrownSummary {
        self.cx()
            .thrown_summary(Value::object(object))
            .unwrap_or_default()
    }

    /// The error of a stopped script. The outermost entry ends the stop.
    pub(crate) fn interrupted(&mut self) -> JsError {
        let watch = Rc::clone(&self.state.watch);
        let stop = if let Cx::Owned(runtime) = &mut self.cx {
            runtime.native_cx().clear_interrupted();
            watch.iterations.set(0);
            watch.stop.take()
        } else {
            watch.stop.borrow().clone()
        };
        JsError::from_engine(stop.unwrap_or(EngineError::Interrupted))
    }

    /// Notes why the script is about to be stopped.
    pub(crate) fn stop(&mut self, stop: EngineError) {
        self.state.watch.stop.replace(Some(stop));
    }

    /// Whether the running script must stop, for a native function that
    /// takes long: it then returns the error this gives. Counts as as many
    /// steps as the engine takes between two questions of its own.
    pub fn poll_stop(&mut self) -> Option<JsError> {
        let watch = Rc::clone(&self.state.watch);
        watch.poll().then(|| {
            let stop = watch.stop.borrow().clone();
            JsError::from_engine(stop.unwrap_or(EngineError::Interrupted))
        })
    }

    /// When a running script is stopped, with [`EngineError::Interrupted`].
    pub fn set_deadline(&mut self, deadline: Option<Instant>) {
        self.state.watch.deadline.set(deadline);
    }

    pub fn global_object(&self) -> JsObject {
        self.lift_object(self.realm_ref().global())
    }

    /// What `this` is for the scripts of this context: the global object,
    /// until [`Context::set_global_this`].
    pub fn global_this(&self) -> JsObject {
        self.lift_object(self.realm_ref().global_this())
    }

    /// Makes `object` the `this` of the context's scripts, and `globalThis`.
    pub fn set_global_this(&mut self, object: &JsObject) -> JsResult<()> {
        let id = self.object(object)?;
        self.cx().set_global_this(id);
        let descriptor = PropertyDescriptor::builder()
            .value(object.clone())
            .writable(true)
            .enumerable(false)
            .configurable(true);
        let global = self.global_object();
        global.define_property_or_throw(JsString::from_static("globalThis"), descriptor, self)?;
        Ok(())
    }

    /// The context of the script that is running: in a host function that of
    /// its caller, past any other native function (HTML's incumbent realm,
    /// but for callbacks). `None` when the host runs something by itself.
    pub fn script_realm(&self) -> Option<RealmHandle> {
        let realm = self.heap_ref().script_realm()?;
        let group = self.state.group.upgrade()?;
        let states = group.states.borrow();
        Some(RealmHandle(Rc::downgrade(states.get(&realm)?)))
    }

    pub fn intrinsics(&self) -> Intrinsics<'_> {
        Intrinsics(self)
    }

    pub fn realm(&self) -> &Realm {
        &self.realm
    }

    pub fn eval(&mut self, source: crate::Source<'_>) -> JsResult<JsValue> {
        crate::Script::parse(source, None, self)?.evaluate(self)
    }

    /// Defines a property of the global object.
    pub fn register_global_property<K: Into<PropertyKey>, V: Into<JsValue>>(
        &mut self,
        key: K,
        value: V,
        attribute: Attribute,
    ) -> JsResult<()> {
        let descriptor = PropertyDescriptor::builder()
            .value(value)
            .writable(attribute.writable())
            .enumerable(attribute.enumerable())
            .configurable(attribute.configurable());
        self.global_object()
            .define_property_or_throw(key, descriptor, self)?;
        Ok(())
    }

    /// Defines a global function that is a constructor.
    pub fn register_global_callable(
        &mut self,
        name: JsString,
        length: usize,
        body: NativeFunction,
    ) -> JsResult<()> {
        self.register_function(name, length, body, true)
    }

    /// Defines a global function.
    pub fn register_global_builtin_callable(
        &mut self,
        name: JsString,
        length: usize,
        body: NativeFunction,
    ) -> JsResult<()> {
        self.register_function(name, length, body, false)
    }

    fn register_function(
        &mut self,
        name: JsString,
        length: usize,
        body: NativeFunction,
        constructor: bool,
    ) -> JsResult<()> {
        let function = function_object(body, name.clone(), length, constructor);
        self.register_global_property(
            name,
            function,
            Attribute::WRITABLE | Attribute::CONFIGURABLE,
        )
    }

    pub fn enqueue_job(&mut self, job: Job) {
        self.announce();
        let executor = Rc::clone(&self.state.executor);
        executor.enqueue_job(job, self);
    }

    pub fn run_jobs(&mut self) -> JsResult<()> {
        self.announce();
        let executor = Rc::clone(&self.state.executor);
        executor.run_jobs(self)
    }

    /// `ClearKeptObjects`.
    pub fn clear_kept_objects(&mut self) {
        self.cx().clear_kept_objects();
    }

    /// `RegExp.prototype.exec` for scripts of the host: it leaves
    /// `RegExp.$1` and the other legacy properties as the page's own last
    /// match set them.
    pub fn unrecorded_regexp_exec(
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context<'_>,
    ) -> JsResult<JsValue> {
        let exec = context.state.objects().regexp_exec.clone();
        context.op(|context| {
            let saved = context.cx().save_legacy_match();
            let result = exec.call(this, args, context);
            context.cx().restore_legacy_match(saved);
            result
        })
    }

    fn drop_unheld_wide(&self) {
        self.state
            .wide
            .borrow_mut()
            .retain(|(units, _)| Rc::strong_count(units) > 1);
    }

    /// Runs a full collection.
    pub fn collect_garbage(&mut self) {
        self.drop_unheld_wide();
        self.cx().run_gc();
        if let Some(group) = self.state.group.upgrade() {
            self.bury_states(&group);
        }
    }

    /// Runs a full collection unless there is little to collect.
    pub fn collect_garbage_if_worthwhile(&mut self) {
        self.drop_unheld_wide();
        self.cx().run_gc_if_worthwhile();
        if let Some(group) = self.state.group.upgrade() {
            self.bury_states(&group);
        }
    }

    /// The bytes the engine's heap takes, free places included.
    pub fn heap_bytes(&self) -> usize {
        self.heap_ref().bytes()
    }

    /// Tells that what the context holds so far, its globals, stays in use.
    /// [`Self::collect_garbage_if_worthwhile`] then waits until a good deal
    /// more is allocated.
    pub fn settle_heap(&mut self) {
        self.cx().settle_heap();
    }

    pub fn host_hooks(&self) -> Rc<dyn HostHooks> {
        Rc::clone(&self.state.hooks)
    }

    pub fn downcast_job_executor<T: 'static>(&self) -> Option<Rc<T>> {
        (Rc::clone(&self.state.executor) as Rc<dyn Any>)
            .downcast()
            .ok()
    }

    pub fn downcast_module_loader<T: 'static>(&self) -> Option<Rc<T>> {
        (Rc::clone(&self.state.loader) as Rc<dyn Any>)
            .downcast()
            .ok()
    }

    pub fn runtime_limits_mut(&mut self) -> &RuntimeLimits {
        &self.state.watch.limits
    }

    fn change_data<R>(&mut self, change: impl FnOnce(&mut DataMap) -> R) -> R {
        self.data.take();
        change(Rc::make_mut(&mut self.state.data.borrow_mut()))
    }

    /// Keeps `value`, one per type, for as long as the context lives; the
    /// one it replaces.
    pub fn insert_data<T: Any>(&mut self, value: T) -> Option<Rc<T>> {
        self.change_data(|data| data.insert(TypeId::of::<T>(), Rc::new(value)))
            .and_then(|old| old.downcast().ok())
    }

    pub fn remove_data<T: Any>(&mut self) -> Option<Rc<T>> {
        self.change_data(|data| data.remove(&TypeId::of::<T>()))
            .and_then(|old| old.downcast().ok())
    }

    pub fn has_data<T: Any>(&self) -> bool {
        self.get_data::<T>().is_some()
    }

    pub fn get_data<T: Any>(&self) -> Option<&T> {
        self.data
            .get_or_init(|| Rc::clone(&self.state.data.borrow()))
            .get(&TypeId::of::<T>())?
            .downcast_ref()
    }
}
