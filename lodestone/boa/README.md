# `boa_engine` over Lodestone's engine

`engine/`, `gc/` and `macros/` are crates with the names and version of Boa
0.22's `boa_engine`, `boa_gc` and `boa_macros`. They offer as much of Boa's
API as Lodestone uses, over the engine of this repository, so that Lodestone
switches engines with few changes. They are not Boa and hold none of its code.

## Use

In Lodestone's workspace manifest:

```toml
[patch.crates-io]
boa_engine = { path = "<this repository>/lodestone/boa/engine" }
boa_gc = { path = "<this repository>/lodestone/boa/gc" }
```

The `annex-b` feature exists for the manifest only; Annex B is always on.
The tests in [`engine/tests/facade.rs`](engine/tests/facade.rs) show the API
as an embedder uses it.

## Differences from Boa

Context and host functions

- `Context` has a lifetime, because a host function borrows the running
  engine. `&mut Context` in signatures needs no change; a field that owns one
  is a `Context<'static>`.
- What reads the heap takes a context, for example `JsValue::to_string`,
  `JsArrayBuffer::byte_length` and `JsObject::code_path`.
- `Context::stack_trace` takes `&mut self`.
- A `JsObject` built without a context (`from_proto_and_data`,
  `with_null_proto`, a native function) gets its heap object at first use;
  it hashes differently before and after, so use as keys only objects that
  came from the engine.
- `NativeFunction::with_quick` (not in Boa) gives a getter a short way to
  answer: a function that sees only the host object, runs no script and may
  decline. The engine calls it without a frame or a `JsValue`.
- `Context::host_handler` (not in Boa) makes a proxy handler that answers
  reads and writes in Rust before any trap is looked up, and
  `Context::host_target` finds the target behind such a proxy.

Modules and jobs

- `ModuleLoader` is callback based, not `async`:
  `load_imported_module(self: Rc<Self>, referrer, request, loaded, context)`.
  Call `loaded.finish(module, context)` at once or later; dropping `loaded`
  leaves the import pending.
- `Module::from_value_as_default` and `Module::namespace` return `JsResult`.
- `SimpleJobExecutor` runs promise jobs only and drops async jobs. The engine
  queues none; an embedder that does brings its own executor.
- `HostHooks::register_job_callback` and `enter_job_callback` stand in for
  Boa's `make_job_callback` and `call_job_callback`. The hook says what to
  remember of a registration and hears of the call; the engine makes it. No
  handle or argument list is made for a callback, and `JobCallback::file`
  and `Context::running_file` share the source path with the code.
- The promise rejection hook is called later than Boa's: when the running
  operation ends or the next host function is entered. Inside it,
  `stack_trace` answers with the files of the rejection, without positions.

Limits

- `Context::set_deadline` (not in Boa) stops a script with
  `EngineError::Interrupted`, which no `catch` or `finally` sees.
  `Script::evaluate_async_with_budget` ignores its budget.
- The loop iteration limit counts back-edges and calls of all loops together,
  in steps of 1,000, and starts again with each entry from the host (an
  evaluation, a call, a job, a module evaluation). Boa counts each loop.
- The recursion, native recursion (not in Boa 0.22) and stack size limits are
  stored but not enforced. Recursion
  that goes too deep throws a catchable `RangeError`, "Maximum call stack
  size exceeded", and so does `JSON.parse` of too deeply nested text. Source
  nested too deeply for the parser, as in `eval`, throws a `SyntaxError`.

Errors

- A thrown error object displays as `name: message` followed by its stack
  lines, not with Boa's `(unknown at :line:column)` suffix. A syntax error of
  `Script::parse` or `Module::parse` does carry the suffix.
- `JsError::from_opaque` has no context to read an error object with;
  `Context::error_of` and `Context::text_of` (not in Boa) do.
- `HostHooks::shown_path` (not in Boa) says how `stack` names a source path.

Startup

- `boa_engine::images` (not in Boa) loads scripts compiled when the program
  was built instead of compiling them again.

Garbage collection

- `JsArrayBuffer::is_detached` (not in Boa) replaces Boa's `data().is_none()`.
- There is no `boa_gc::force_collect`: a runtime belongs to its context, so
  `Context::collect_garbage` (not in Boa) collects it.
- `boa_gc::Gc` is an `Rc` that the collector follows through `Trace`. A field
  left out of a trace keeps what it holds alive; it never frees too early.
