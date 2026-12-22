use crate::{ADD, Engine, LOOP, cpu_us};
use rquickjs::allocator::RustAllocator;
use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Error, Function, Runtime, Value};

pub struct QuickJs;

pub struct State {
    context: Context,
    _runtime: Runtime,
}

fn sloppy() -> EvalOptions {
    let mut options = EvalOptions::default();
    options.strict = false;
    options
}

fn message(ctx: &Ctx<'_>, error: Error) -> String {
    if !matches!(error, Error::Exception) {
        return error.to_string();
    }
    let value = ctx.catch();
    match value.as_exception() {
        Some(exception) => exception.message().unwrap_or_default(),
        None => format!("{value:?}"),
    }
}

/// Whether the script's directive prologue starts with `"use strict"`.
fn starts_strict(source: &str) -> bool {
    let mut rest = source;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if let Some(comment) = rest.strip_prefix("//") {
            rest = comment.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            return rest.starts_with("\"use strict\"") || rest.starts_with("'use strict'");
        }
    }
}

impl Engine for QuickJs {
    type Context = State;

    fn start(counting: bool) -> Result<State, String> {
        // The memory binary routes QuickJS's allocations through Rust's allocator.
        let runtime = if counting {
            Runtime::new_with_alloc(RustAllocator)
        } else {
            Runtime::new()
        }
        .map_err(|e| e.to_string())?;
        runtime.set_max_stack_size(8 << 20);
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;
        context.with(|ctx| {
            ctx.eval::<Value, _>("1+1")
                .map(drop)
                .map_err(|e| message(&ctx, e))
        })?;
        Ok(State {
            context,
            _runtime: runtime,
        })
    }

    /// rquickjs has no safe compile-only call for scripts. A leading `throw 0`
    /// makes QuickJS parse and compile everything, instantiate the top-level
    /// declarations and stop at the first statement.
    fn compile(state: &mut State, source: &str, _name: &str) -> Result<(), String> {
        let body = source.strip_prefix('\u{feff}').unwrap_or(source);
        let body = match body.strip_prefix("#!") {
            Some(rest) => rest.find('\n').map_or("", |at| &rest[at..]),
            None => body,
        };
        let prefix = if starts_strict(body) {
            "\"use strict\";throw 0;"
        } else {
            "throw 0;"
        };
        let text = [prefix, body].concat();
        state.context.with(
            |ctx| match ctx.eval_with_options::<Value, _>(text, sloppy()) {
                Err(Error::Exception) => {
                    let thrown = ctx.catch();
                    if thrown.as_int() == Some(0) {
                        return Ok(());
                    }
                    Err(match thrown.as_exception() {
                        Some(exception) => exception.message().unwrap_or_default(),
                        None => format!("{thrown:?}"),
                    })
                }
                Err(error) => Err(error.to_string()),
                Ok(_) => Err("the script ran".to_owned()),
            },
        )
    }

    fn script(state: &mut State, source: &str) -> Result<String, String> {
        state.context.with(|ctx| {
            ctx.eval_with_options::<Value, _>(source, sloppy())
                .map_err(|e| message(&ctx, e))?;
            ctx.eval::<String, _>("__out").map_err(|e| message(&ctx, e))
        })
    }

    fn js_to_native(state: &mut State, n: u32) -> Result<f64, String> {
        state.context.with(|ctx| {
            let nat =
                Function::new(ctx.clone(), |a: f64, b: f64| a + b).map_err(|e| message(&ctx, e))?;
            ctx.globals()
                .set("nat", nat)
                .map_err(|e| message(&ctx, e))?;
            let start = cpu_us();
            ctx.eval::<Value, _>(format!("{LOOP}({n})"))
                .map_err(|e| message(&ctx, e))?;
            Ok(cpu_us() - start)
        })
    }

    fn native_to_js(state: &mut State, n: u32) -> Result<f64, String> {
        state.context.with(|ctx| {
            let add: Function = ctx.eval(ADD).map_err(|e| message(&ctx, e))?;
            let mut sum = 0.0_f64;
            let start = cpu_us();
            for _ in 0..n {
                sum = add.call((sum, 1)).map_err(|e| message(&ctx, e))?;
            }
            let us = cpu_us() - start;
            std::hint::black_box(sum);
            Ok(us)
        })
    }
}
