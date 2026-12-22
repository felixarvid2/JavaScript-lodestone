use crate::{ADD, Engine, LOOP, cpu_us};
use boa_engine::{Context, JsResult, JsValue, NativeFunction, Script, Source, js_string};

pub struct Boa;

pub struct State {
    context: Context,
    /// Compiled scripts, kept so that their code counts as retained.
    scripts: Vec<Script>,
}

fn eval(context: &mut Context, source: &str) -> Result<JsValue, String> {
    context
        .eval(Source::from_bytes(source))
        .map_err(|e| e.to_string())
}

fn add(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let a = args.first().map_or(Ok(0.0), |v| v.to_number(context))?;
    let b = args.get(1).map_or(Ok(0.0), |v| v.to_number(context))?;
    Ok(JsValue::from(a + b))
}

impl Engine for Boa {
    type Context = State;

    fn start(_counting: bool) -> Result<State, String> {
        let mut context = Context::default();
        // Room for Octane's deeper recursion.
        let limits = context.runtime_limits_mut();
        limits.set_recursion_limit(20_000);
        limits.set_stack_size_limit(1 << 20);
        eval(&mut context, "1+1")?;
        Ok(State {
            context,
            scripts: Vec::new(),
        })
    }

    fn compile(state: &mut State, source: &str, _name: &str) -> Result<(), String> {
        let script = Script::parse(Source::from_bytes(source), None, &mut state.context)
            .map_err(|e| e.to_string())?;
        script
            .codeblock(&mut state.context)
            .map_err(|e| e.to_string())?;
        state.scripts.push(script);
        Ok(())
    }

    fn script(state: &mut State, source: &str) -> Result<String, String> {
        eval(&mut state.context, source)?;
        let out = eval(&mut state.context, "__out")?;
        let text = out
            .to_string(&mut state.context)
            .map_err(|e| e.to_string())?;
        Ok(text.to_std_string_lossy())
    }

    fn js_to_native(state: &mut State, n: u32) -> Result<f64, String> {
        state
            .context
            .register_global_builtin_callable(
                js_string!("nat"),
                2,
                NativeFunction::from_fn_ptr(add),
            )
            .map_err(|e| e.to_string())?;
        let source = format!("{LOOP}({n})");
        let start = cpu_us();
        eval(&mut state.context, &source)?;
        Ok(cpu_us() - start)
    }

    fn native_to_js(state: &mut State, n: u32) -> Result<f64, String> {
        let function = eval(&mut state.context, ADD)?;
        let function = function.as_callable().ok_or("not callable")?;
        let mut sum = JsValue::from(0);
        let start = cpu_us();
        for _ in 0..n {
            sum = function
                .call(
                    &JsValue::undefined(),
                    &[sum, JsValue::from(1)],
                    &mut state.context,
                )
                .map_err(|e| e.to_string())?;
        }
        let us = cpu_us() - start;
        std::hint::black_box(sum);
        Ok(us)
    }
}
