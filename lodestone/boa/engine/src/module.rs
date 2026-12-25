//! Modules: their records, and the graph's loading through a
//! [`ModuleLoader`].
//!
//! Boa's loader is an `async fn` whose future borrows the context, so its
//! host needs an executor that pins one. Here the loader gets a
//! [`ModuleLoaded`] to call when it has the module, at once or in a later
//! task.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use boa_gc::{Finalize, Trace, Tracer};
use oxide_core::vm::module::ModuleSource;
use oxide_core::{ObjectId, Rooted, Value};
use quickjs_oxide::engine::api::embedder;

use crate::builtins_js::{JsFunction, JsPromise};
use crate::job::PromiseJob;
use crate::native_function::{NativeFunction, function_object};
use crate::realm::Realm;
use crate::script::Source;
use crate::{Context, JsNativeError, JsObject, JsResult, JsString, JsValue};

/// A `with` attribute of an import.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportAttribute {
    key: JsString,
    value: JsString,
}

impl ImportAttribute {
    pub fn new(key: JsString, value: JsString) -> Self {
        ImportAttribute { key, value }
    }

    pub fn key(&self) -> &JsString {
        &self.key
    }

    pub fn value(&self) -> &JsString {
        &self.value
    }
}

/// What a module or script asks to import.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleRequest {
    specifier: JsString,
    attributes: Box<[ImportAttribute]>,
}

impl ModuleRequest {
    pub fn new(specifier: JsString, mut attributes: Box<[ImportAttribute]>) -> Self {
        attributes.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        ModuleRequest {
            specifier,
            attributes,
        }
    }

    pub(crate) fn from_text(specifier: JsString, attributes: &[(String, String)]) -> Self {
        let attributes = attributes
            .iter()
            .map(|(key, value)| ImportAttribute::new(key.as_str().into(), value.as_str().into()))
            .collect();
        Self::new(specifier, attributes)
    }

    pub fn specifier(&self) -> &JsString {
        &self.specifier
    }

    pub fn attributes(&self) -> &[ImportAttribute] {
        &self.attributes
    }

    pub fn get_attribute(&self, key: &str) -> Option<&JsString> {
        self.attributes
            .iter()
            .find(|attribute| attribute.key == key)
            .map(|attribute| &attribute.value)
    }
}

/// The static imports and re-exports of the module `source`, in order.
pub fn requests(source: &str) -> JsResult<Vec<ModuleRequest>> {
    let requests = embedder::module_requests(source.as_bytes())
        .map_err(|error| JsNativeError::from_compile(&error))?;
    Ok(requests
        .iter()
        .map(|request| {
            ModuleRequest::from_text(request.specifier.as_str().into(), &request.attributes)
        })
        .collect())
}

/// Who imports.
#[derive(Clone, Debug)]
pub enum Referrer {
    Module(Module),
    Realm(Realm),
    /// A script, by its path.
    Script(PathBuf),
}

impl Referrer {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Referrer::Module(module) => module.path(),
            Referrer::Realm(_) => None,
            Referrer::Script(path) => Some(path),
        }
    }
}

type Loaded = Box<dyn FnOnce(JsResult<Module>, &mut Context<'_>)>;

/// Receives an imported module. Dropped instead, the import never settles.
pub struct ModuleLoaded(Loaded);

impl ModuleLoaded {
    pub fn finish(self, module: JsResult<Module>, context: &mut Context<'_>) {
        (self.0)(module, context);
    }
}

impl std::fmt::Debug for ModuleLoaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ModuleLoaded")
    }
}

/// Finds and loads what modules import.
pub trait ModuleLoader: Any {
    /// `HostLoadImportedModule`.
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        loaded: ModuleLoaded,
        context: &mut Context<'_>,
    );

    /// Fills `import.meta`, before the module first runs.
    fn init_import_meta(
        self: Rc<Self>,
        _import_meta: &JsObject,
        _module: &Module,
        _context: &mut Context<'_>,
    ) {
    }
}

/// Refuses every import.
#[derive(Clone, Copy, Debug)]
pub struct IdleModuleLoader;

impl ModuleLoader for IdleModuleLoader {
    fn load_imported_module(
        self: Rc<Self>,
        _: Referrer,
        _: ModuleRequest,
        loaded: ModuleLoaded,
        context: &mut Context<'_>,
    ) {
        let error = JsNativeError::typ()
            .with_message("module resolution is disabled for this context")
            .into();
        loaded.finish(Err(error), context);
    }
}

struct Inner {
    root: Rooted,
    path: Option<PathBuf>,
    /// The imported modules, once all are here.
    requested: RefCell<Option<Vec<Module>>>,
    /// Whether [`ModuleLoader::init_import_meta`] ran.
    meta: Cell<bool>,
}

/// A module record.
#[derive(Clone)]
pub struct Module(Rc<Inner>);

impl PartialEq for Module {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Module {}

impl Hash for Module {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state);
    }
}

impl std::fmt::Debug for Module {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Module")
            .field("path", &self.0.path)
            .finish()
    }
}

impl Finalize for Module {}

// A module is a root of its own: the loader keeps every module it made.
impl Trace for Module {
    fn trace(&self, _: &mut Tracer<'_, '_>) {}
    fn run_finalizer(&self) {}
}

/// The loading of a graph, shared by the callbacks of its imports.
struct Loading {
    done: RefCell<Option<Loaded>>,
    pending: Cell<usize>,
    visited: RefCell<HashSet<Module>>,
    root: Module,
}

impl Module {
    fn make(
        name: &str,
        path: Option<PathBuf>,
        source: ModuleSource,
        context: &mut Context<'_>,
    ) -> JsResult<Self> {
        let made = context.cx().new_module(name, source);
        let made = made.map_err(|thrown| context.thrown(thrown))?;
        let root = context.cx().root(Value::object(made));
        Ok(Module(Rc::new(Inner {
            root,
            path,
            requested: RefCell::new(None),
            meta: Cell::new(false),
        })))
    }

    pub fn parse(
        source: Source<'_>,
        _: Option<Realm>,
        context: &mut Context<'_>,
    ) -> JsResult<Self> {
        let name = source.filename();
        let compiled =
            embedder::compile_module(&mut context.cx(), &source.bytes(), source.filename());
        let compiled = compiled.map_err(|error| context.compile_error(&error))?;
        let path = source.path().map(Path::to_owned);
        let module = Self::make(name, path.clone(), compiled, context)?;
        if let Some(path) = path {
            context
                .state
                .modules
                .borrow_mut()
                .insert(path, module.clone());
        }
        Ok(module)
    }

    pub fn parse_json(json: JsString, context: &mut Context<'_>) -> JsResult<Self> {
        let source = embedder::json_module(json.to_vec());
        Self::make("<json>", None, source, context)
    }

    /// A module whose default export is `value`.
    pub fn from_value_as_default(value: JsValue, context: &mut Context<'_>) -> JsResult<Self> {
        context.op(|context| {
            let value = context.lower(&value)?;
            let source = ModuleSource::Synthetic {
                exports: vec![("default".into(), value)],
            };
            Self::make("<value>", None, source, context)
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.0.path.as_deref()
    }

    fn id(&self) -> ObjectId {
        assert!(!self.0.root.is_gone(), "a module of a living context");
        self.0.root.value().as_object().expect("a module record")
    }

    /// `LoadRequestedModules`, then `done`.
    fn load_graph(&self, done: Loaded, context: &mut Context<'_>) {
        let loading = Rc::new(Loading {
            done: RefCell::new(Some(done)),
            pending: Cell::new(1),
            visited: RefCell::default(),
            root: self.clone(),
        });
        self.inner_load(&loading, context);
    }

    /// `InnerModuleLoading`.
    fn inner_load(&self, loading: &Rc<Loading>, context: &mut Context<'_>) {
        if loading.visited.borrow_mut().insert(self.clone()) {
            let requested = self.0.requested.borrow().clone();
            if let Some(requested) = requested {
                loading.pending.set(loading.pending.get() + requested.len());
                for module in requested {
                    module.inner_load(loading, context);
                }
            } else {
                self.load_requests(loading, context);
            }
        }
        loading.pending.set(loading.pending.get() - 1);
        if loading.pending.get() == 0
            && let Some(done) = loading.done.take()
        {
            done(Ok(loading.root.clone()), context);
        }
    }

    /// Asks the loader for everything this module imports.
    fn load_requests(&self, loading: &Rc<Loading>, context: &mut Context<'_>) {
        let requests = context.cx().module_requests(self.id());
        let found: Rc<RefCell<Vec<Option<Module>>>> =
            Rc::new(RefCell::new(vec![None; requests.len()]));
        loading.pending.set(loading.pending.get() + requests.len());
        if requests.is_empty() {
            self.set_requested(Vec::new(), context);
        }
        for (index, request) in requests.iter().enumerate() {
            let specifier = JsString::from(request.specifier.as_str());
            let request = ModuleRequest::from_text(specifier, &request.attributes);
            let (loading, found, module) = (Rc::clone(loading), Rc::clone(&found), self.clone());
            let loaded = ModuleLoaded(Box::new(move |result, context| {
                // The first failure fails the graph.
                let imported = match result {
                    Ok(imported) => imported,
                    Err(error) => {
                        if let Some(done) = loading.done.take() {
                            done(Err(error), context);
                        }
                        return;
                    }
                };
                found.borrow_mut()[index] = Some(imported.clone());
                let all: Option<Vec<Module>> = found.borrow().iter().cloned().collect();
                if let Some(all) = all {
                    module.set_requested(all, context);
                }
                if loading.done.borrow().is_some() {
                    imported.inner_load(&loading, context);
                }
            }));
            let loader = Rc::clone(&context.state.loader);
            loader.load_imported_module(Referrer::Module(self.clone()), request, loaded, context);
        }
    }

    fn set_requested(&self, modules: Vec<Module>, context: &mut Context<'_>) {
        let ids: Vec<ObjectId> = modules.iter().map(Module::id).collect();
        context.cx().set_requested_modules(self.id(), &ids);
        self.0.requested.replace(Some(modules));
    }

    /// Loads everything the module imports: a promise.
    pub fn load(&self, context: &mut Context<'_>) -> JsPromise {
        let (promise, functions) = JsPromise::new_pending(context);
        self.load_graph(
            Box::new(move |result, context| {
                let settled = match result {
                    Ok(_) => functions.resolve.call(&JsValue::undefined(), &[], context),
                    Err(error) => reject(&functions.reject, error, context),
                };
                // A resolving function throws only when the script is stopped.
                drop(settled);
            }),
            context,
        );
        promise
    }

    /// Gives every module of the graph its `import.meta`.
    fn init_meta(&self, context: &mut Context<'_>) {
        if self.0.meta.replace(true) {
            return;
        }
        if let Some(meta) = context.cx().module_import_meta(self.id()) {
            let meta = context.lift_object(meta);
            let loader = Rc::clone(&context.state.loader);
            loader.init_import_meta(&meta, self, context);
        }
        let requested = self.0.requested.borrow().clone();
        for module in requested.into_iter().flatten() {
            module.init_meta(context);
        }
    }

    pub fn link(&self, context: &mut Context<'_>) -> JsResult<()> {
        self.init_meta(context);
        let linked = context.cx().link_module(self.id());
        linked.map_err(|thrown| context.thrown(thrown))
    }

    pub fn evaluate(&self, context: &mut Context<'_>) -> JsResult<JsPromise> {
        context.op(|context| {
            let evaluated = context.cx().evaluate_module(self.id());
            JsPromise::from_object(context.lift_object_result(evaluated)?)
        })
    }

    /// The module's namespace object, once linked.
    pub fn namespace(&self, context: &mut Context<'_>) -> JsResult<JsObject> {
        let namespace = context.cx().module_namespace(self.id());
        context.lift_object_result(namespace)
    }

    /// Loads, links and evaluates: the promise of all of it.
    pub fn load_link_evaluate(&self, context: &mut Context<'_>) -> JsPromise {
        let (promise, functions) = JsPromise::new_pending(context);
        self.load_graph(
            Box::new(move |result, context| {
                later(context, move |context| {
                    let evaluation = result.and_then(|module| {
                        module.link(context)?;
                        module.evaluate(context)
                    });
                    match evaluation {
                        Ok(evaluation) => functions.resolve.call(
                            &JsValue::undefined(),
                            &[evaluation.into()],
                            context,
                        ),
                        // Not to be caught: the host has to hear of it.
                        Err(error) if error.as_engine().is_some() => Err(error),
                        Err(error) => reject(&functions.reject, error, context),
                    }
                });
            }),
            context,
        );
        promise
    }
}

/// Runs `job` as a promise job. A graph's evaluation is one: it waits for the
/// loading, also when that took no time, and runs under what the host puts
/// around each job, such as a deadline.
fn later<F>(context: &mut Context<'_>, job: F)
where
    F: FnOnce(&mut Context<'_>) -> JsResult<JsValue> + 'static,
{
    context.enqueue_job(PromiseJob::new(job).into());
}

fn reject(
    function: &JsFunction,
    error: crate::JsError,
    context: &mut Context<'_>,
) -> JsResult<JsValue> {
    let error = error.into_opaque(context)?;
    function.call(&JsValue::undefined(), &[error], context)
}

/// `import()`: settles `promise` with the namespace of what `request` names.
pub(crate) fn import(
    referrer: &str,
    request: ModuleRequest,
    promise: JsObject,
    context: &mut Context<'_>,
) {
    let path = PathBuf::from(referrer);
    let module = context.state.modules.borrow().get(&path).cloned();
    let referrer = match module {
        Some(module) => Referrer::Module(module),
        None if referrer == crate::script::UNNAMED || referrer.is_empty() => {
            Referrer::Realm(Realm::default())
        }
        None => Referrer::Script(path),
    };
    let loaded = ModuleLoaded(Box::new(move |result, context| match result {
        Ok(module) => {
            let promise = promise.clone();
            module.load_graph(
                Box::new(move |result, context| {
                    later(context, move |context| {
                        let started = result.and_then(|module| {
                            module.link(context)?;
                            let evaluation = module.evaluate(context)?;
                            settle_after(&evaluation, module, promise.clone(), context)
                        });
                        match started {
                            Ok(()) => {}
                            Err(error) if error.as_engine().is_some() => return Err(error),
                            Err(error) => fail(&promise, error, context),
                        }
                        Ok(JsValue::undefined())
                    });
                }),
                context,
            );
        }
        Err(error) => fail(&promise, error, context),
    }));
    let loader = Rc::clone(&context.state.loader);
    loader.load_imported_module(referrer, request, loaded, context);
}

fn fail(promise: &JsObject, error: crate::JsError, context: &mut Context<'_>) {
    let _ = context.op(|context| {
        let error = error.into_opaque(context)?;
        let error = context.lower(&error)?;
        let promise = context.object(promise)?;
        context.cx().reject_promise(promise, error);
        Ok(())
    });
}

/// Settles an `import()`'s promise when `evaluation` does.
fn settle_after(
    evaluation: &JsPromise,
    module: Module,
    promise: JsObject,
    context: &mut Context<'_>,
) -> JsResult<()> {
    let handler = |function| {
        let object = function_object(function, JsString::default(), 1, false);
        JsFunction::from_object(object)
    };
    let captures = ModuleImport { module, promise };
    let fulfilled = NativeFunction::from_copy_closure_with_captures(
        |_, _, import: &ModuleImport, context| {
            context.op(|context| {
                let namespace = import.module.namespace(context)?;
                let namespace = Value::object(context.object(&namespace)?);
                let promise = context.object(&import.promise)?;
                let resolved = context.cx().resolve_promise(promise, namespace);
                resolved.map_err(|thrown| context.thrown(thrown))
            })?;
            Ok(JsValue::undefined())
        },
        captures.clone(),
    );
    let rejected = NativeFunction::from_copy_closure_with_captures(
        |_, args, import: &ModuleImport, context| {
            let error = args.first().cloned().unwrap_or_default();
            fail(&import.promise, crate::JsError::from_opaque(error), context);
            Ok(JsValue::undefined())
        },
        captures,
    );
    evaluation.then(handler(fulfilled), handler(rejected), context)?;
    Ok(())
}

#[derive(Clone)]
struct ModuleImport {
    module: Module,
    promise: JsObject,
}

impl Finalize for ModuleImport {}

impl Trace for ModuleImport {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        self.promise.trace(tracer);
    }

    fn run_finalizer(&self) {}
}
