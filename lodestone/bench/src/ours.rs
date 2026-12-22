use crate::{ADD, Engine, LOOP, cpu_us};
use quickjs_oxide::engine::api::core::Host as _;
use quickjs_oxide::engine::api::core::test262::Worker;
use quickjs_oxide::engine::api::core::{Context, Runtime, RuntimeError, Scope, Value};
use quickjs_oxide_host::SystemHost;

pub struct Ours;

pub struct State {
    context: Context,
    runtime: Runtime,
    /// The compile-only worker: its own runtime, made before the clock starts.
    worker: Option<Worker>,
}

fn message(runtime: &Runtime, error: RuntimeError) -> String {
    match error {
        RuntimeError::Exception(value) => runtime
            .print_value(&value)
            .unwrap_or_else(|_| format!("{value:?}")),
        other => other.to_string(),
    }
}

impl State {
    fn eval(&self, source: &str) -> Result<Value, String> {
        self.context
            .eval(source)
            .map_err(|e| message(&self.runtime, e))
    }
}

fn worker() -> Result<Worker, String> {
    Worker::new(false, Box::new(SystemHost::default().into_core()))
}

impl Engine for Ours {
    type Context = State;

    fn start(_counting: bool) -> Result<State, String> {
        let runtime = Runtime::new_with_host_services(SystemHost::default());
        let context = runtime.context();
        let state = State {
            context,
            runtime,
            worker: None,
        };
        state.eval("1+1")?;
        Ok(state)
    }

    fn compile(state: &mut State, source: &str, name: &str) -> Result<(), String> {
        let worker = state.worker.as_mut().ok_or("no worker")?;
        worker
            .compile_script(source, name)
            .map(drop)
            .map_err(|failure| format!("{failure:?}"))
    }

    /// Only `eval` compiles lazily, so the script stops at its first line.
    fn compile_lazy(state: &mut State, source: &str) -> Result<f64, String> {
        state.eval("var __stop = true")?;
        let source = format!("if (__stop) throw 'stopped';{source}");
        let start = cpu_us();
        let result = state.context.eval(&source);
        let took = cpu_us() - start;
        match result {
            Err(RuntimeError::Exception(Value::String(_))) => Ok(took),
            other => Err(format!("{other:?}")),
        }
    }

    fn prepare_compile(state: &mut State) -> Result<(), String> {
        state.worker = Some(worker()?);
        Ok(())
    }

    fn script(state: &mut State, source: &str) -> Result<String, String> {
        state.eval(source)?;
        match state.eval("__out")? {
            Value::String(text) => Ok(text.to_utf8_lossy()),
            other => Err(format!("__out is {other:?}")),
        }
    }

    fn js_to_native(state: &mut State, n: u32) -> Result<f64, String> {
        let global = state.context.global_object().map_err(|e| e.to_string())?;
        state
            .context
            .define_function(&global, "nat", 2, |_: &mut Scope<'_>, a: f64, b: f64| {
                Ok(a + b)
            })
            .map_err(|e| e.to_string())?;
        let source = format!("{LOOP}({n})");
        let start = cpu_us();
        state.eval(&source)?;
        Ok(cpu_us() - start)
    }

    fn native_to_js(state: &mut State, n: u32) -> Result<f64, String> {
        let Value::Object(add) = state.eval(ADD)? else {
            return Err("not a function".to_owned());
        };
        let add = state
            .context
            .as_callable(&add)
            .map_err(|e| e.to_string())?
            .ok_or("not callable")?;
        let mut sum = Value::Int(0);
        let start = cpu_us();
        for _ in 0..n {
            sum = state
                .context
                .call(&add, Value::Undefined, &[sum, Value::Int(1)])
                .map_err(|e| message(&state.runtime, e))?;
        }
        let us = cpu_us() - start;
        std::hint::black_box(sum);
        Ok(us)
    }
}
