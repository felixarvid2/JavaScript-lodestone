//! What the engine asks of its host, answered by the context's hooks.

use std::any::Any;
use std::rc::Rc;

use oxide_core::host::{Host, Monotonic, RejectionEvent, Stream};
use oxide_core::{Embedder, NativeCx, ObjectId, RealmId, Runtime, ShownFile, Throw, Value};

use crate::builtins::promise::OperationType;
use crate::builtins_js::JsFunction;
use crate::context::{Cx, Group, Watch};
use crate::job::{JobCallback, PromiseJob};
use crate::module::ModuleRequest;
use crate::realm::Realm;
use crate::script::UNNAMED;
use crate::{Context, JsString, JsValue};

/// The machine's clock and entropy, and the watch on the running script.
pub(crate) struct SystemHost {
    system: quickjs_oxide_host::CoreSystemHost,
    watch: Rc<Watch>,
}

impl SystemHost {
    pub fn new(watch: Rc<Watch>) -> Self {
        SystemHost {
            system: Default::default(),
            watch,
        }
    }
}

impl Host for SystemHost {
    // The engine writes nothing here: the console is Lodestone's.
    fn write(&mut self, _: Stream, _: &[u8]) {}

    fn now_ms(&mut self) -> f64 {
        self.system.now_ms()
    }

    fn local_tz_offset_minutes(&mut self, utc_ms: f64) -> i32 {
        self.system.local_tz_offset_minutes(utc_ms)
    }

    // Pages take the zone out of the brackets, which every browser writes. The name says no more
    // than the offset before it: which place it is stays unsaid.
    fn time_zone_name(&mut self, offset: i32) -> Option<String> {
        if offset == 0 {
            return Some("Coordinated Universal Time".into());
        }
        let sign = if offset < 0 { '+' } else { '-' };
        let (hours, minutes) = (offset.abs() / 60, offset.abs() % 60);
        Some(format!("GMT{sign}{hours:02}:{minutes:02}"))
    }

    fn random_seed(&mut self) -> u64 {
        self.system.random_seed()
    }

    fn monotonic(&mut self) -> Monotonic {
        self.system.monotonic()
    }

    fn performance_now_ms(&mut self) -> f64 {
        self.system.performance_now_ms()
    }

    fn interrupt(&mut self) -> bool {
        self.watch.poll()
    }
}

struct Hooks(Rc<Group>);

pub(crate) fn install(runtime: &mut Runtime, group: &Rc<Group>) {
    runtime.set_embedder(Rc::new(Hooks(Rc::clone(group))));
}

impl Hooks {
    fn context<'c>(&self, cx: &'c mut NativeCx<'_>) -> Context<'c> {
        let state = self.0.state(cx.running_realm());
        Context::new_native(Cx::Native(cx.reborrow()), &state)
    }
}

/// Queues the engine's new jobs with the context's executor and tells the
/// hooks of the rejected promises.
#[cold]
pub(crate) fn announce(context: &mut Context<'_>) {
    let (jobs, rejections) = context.cx().announce();
    let rejections: Vec<_> = rejections
        .into_iter()
        .filter_map(|rejection| {
            let promise = context.lift_object(rejection.promise.as_object()?);
            let promise = promise.downcast().ok()?;
            Some((rejection.event, promise, rejection.realm, rejection.files))
        })
        .collect();
    for job in jobs {
        // A job the host runs is an entry of its own.
        let job = PromiseJob::new(move |context| {
            context.op(|context| {
                let result = context.cx().run_job(job);
                let result = result.map_err(|thrown| context.thrown(thrown));
                result.map(|()| JsValue::undefined())
            })
        });
        let executor = Rc::clone(&context.state.executor);
        executor.enqueue_job(job.into(), context);
    }
    for (event, promise, realm, files) in rejections {
        let operation = match event {
            RejectionEvent::Rejected => OperationType::Reject,
            RejectionEvent::Handled => OperationType::Handle,
        };
        // The hook hears of it later than Boa's; what it asks about the stack
        // is answered as of then.
        let hear = |context: &mut Context<'_>| {
            let state = Rc::clone(&context.state);
            let previous = state.past_stack.replace(Some(files));
            let hooks = Rc::clone(&state.hooks);
            hooks.promise_rejection_tracker(&promise, operation, context);
            state.past_stack.replace(previous);
        };
        if realm == context.state.realm {
            hear(context);
        } else if let Some(state) = context.state.group.upgrade().map(|g| g.state(realm)) {
            context.enter_state(&state, hear);
        }
    }
}

/// The engine's file name for the code of `eval` and `Function`.
const DYNAMIC: &str = "<input>";

impl Embedder for Hooks {
    fn register_callback(&self, cx: &mut NativeCx<'_>, callback: Value) -> Option<Rc<dyn Any>> {
        let mut context = self.context(cx);
        let callback = JsFunction::from_object(context.lift_object(callback.as_object()?))?;
        let hooks = Rc::clone(&context.state.hooks);
        hooks
            .make_job_callback(callback, &mut context)
            .into_host_defined()
    }

    fn call_callback(
        &self,
        cx: &mut NativeCx<'_>,
        callback: Value,
        registered: &Rc<dyn Any>,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Throw> {
        let mut context = self.context(cx);
        let function = callback
            .as_object()
            .and_then(|callback| JsFunction::from_object(context.lift_object(callback)));
        let Some(function) = function else {
            return context.cx().call(callback, this, args);
        };
        let job = JobCallback::with_registered(function, Rc::clone(registered));
        let this = context.lift(this);
        let args: Vec<JsValue> = args.iter().map(|&arg| context.lift(arg)).collect();
        let hooks = Rc::clone(&context.state.hooks);
        let result = hooks.call_job_callback(&job, &this, &args, &mut context);
        context.finish(result)
    }

    fn may_compile_strings(
        &self,
        cx: &mut NativeCx<'_>,
        parameters: &[Value],
        body: Value,
        direct: bool,
    ) -> Result<(), Throw> {
        let mut context = self.context(cx);
        let text = |context: &mut Context<'_>, value: Value| -> JsString {
            context.lift(value).as_string().unwrap_or_default()
        };
        let parameters: Vec<JsString> = parameters
            .iter()
            .map(|&parameter| text(&mut context, parameter))
            .collect();
        let body = text(&mut context, body);
        let hooks = Rc::clone(&context.state.hooks);
        let allowed = hooks.ensure_can_compile_strings(
            Realm::default(),
            &parameters,
            &body,
            direct,
            &mut context,
        );
        allowed.map_err(|error| context.raise(error))
    }

    fn code_for_eval(
        &self,
        cx: &mut NativeCx<'_>,
        argument: Value,
    ) -> Result<Option<Value>, Throw> {
        let mut context = self.context(cx);
        let argument = context.lift(argument);
        let hooks = Rc::clone(&context.state.hooks);
        match hooks.code_for_eval(&argument, &mut context) {
            Ok(None) => Ok(None),
            Ok(Some(code)) => context.finish(Ok(code.into())).map(Some),
            Err(error) => Err(context.raise(error)),
        }
    }

    fn shown_file(&self, file: &str) -> Option<ShownFile> {
        if file == DYNAMIC {
            return Some(ShownFile {
                name: UNNAMED.to_owned(),
                position: true,
            });
        }
        let (name, position) = self.0.state(RealmId::MAIN).hooks.shown_path(file)?;
        Some(ShownFile { name, position })
    }

    fn import_module(
        &self,
        cx: &mut NativeCx<'_>,
        referrer: &str,
        specifier: Value,
        attributes: Vec<(String, String)>,
        promise: ObjectId,
    ) {
        let mut context = self.context(cx);
        let specifier = context.lift(specifier).as_string().unwrap_or_default();
        let request = ModuleRequest::from_text(specifier, &attributes);
        let promise = context.lift_object(promise);
        crate::module::import(referrer, request, promise, &mut context);
    }
}
