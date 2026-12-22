//! Line-delimited, test-only Test262 host over the embedding API. Each request
//! gets a new runtime. No filesystem or network loader is installed: module
//! fixtures come from the parent (`lodestone/test262.py`).
//!
//! Adapted from Lodestone's `crates/lode-js/examples/test262.rs`, with the
//! same protocol and pass criteria so the counts are comparable.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use quickjs_oxide::engine::api::core::{
    Context, Host, ModuleImportAttributes, ModuleLoader, ModuleScope, ModuleSource,
    NativeErrorKind, PendingJobOutcome, PromiseState, Runtime, RuntimeError, RuntimeOptions,
    Stream, Value, declare_thread_stack,
};
use serde_json::{Value as Json, json};

// `$262` is the engine's own (`Context::install_test262_host`).
const PRELUDE: &str = r#"
let __lode262done = 0;
function print(s) {
  if(s === 'Test262:AsyncTestComplete') __lode262done = __lode262done === 0 ? 1 : -1;
  else if(typeof s === 'string' && s.startsWith('Test262:AsyncTestFailure:')) __lode262done = -1;
}
"#;

/// Wall-clock budget of one script, as Lodestone's `Limits::deadline`. A
/// request may ask for another, in seconds, as `deadline`.
const DEADLINE: Duration = Duration::from_secs(1);
const DEADLINE_ERROR: &str = "script deadline exceeded";
const STACK: usize = 256 << 20;

/// The deadline of the running script; output is discarded so that nothing
/// but answers reaches the protocol's stream.
struct DeadlineHost(Rc<Cell<Instant>>);

impl Host for DeadlineHost {
    fn write(&mut self, _stream: Stream, _text: &[u8]) {}

    fn interrupt(&mut self) -> bool {
        Instant::now() >= self.0.get()
    }
}

/// `specifier` resolved against the URL `base`; `None` for a bare specifier,
/// which Lodestone's empty import map rejects.
fn resolve(base: &str, specifier: &str) -> Option<String> {
    if specifier.contains("://") {
        return Some(specifier.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    let (authority, path) = rest.split_once('/')?;
    let mut segments: Vec<&str> = if specifier.starts_with('/') {
        Vec::new()
    } else if specifier.starts_with("./") || specifier.starts_with("../") {
        let mut directory: Vec<&str> = path.split('/').collect();
        directory.pop();
        directory
    } else {
        return None;
    };
    for part in specifier.trim_start_matches('/').split('/') {
        match part {
            "." => {}
            ".." => {
                segments.pop();
            }
            part => segments.push(part),
        }
    }
    Some(format!("{scheme}://{authority}/{}", segments.join("/")))
}

/// The files a case may import, by URL. A JSON, text or bytes module is
/// named `url#type`: the same file may also be a JavaScript module.
struct Fixtures(HashMap<String, Vec<u8>>);

fn type_error(scope: &mut ModuleScope<'_>, message: &str) -> Value {
    scope
        .new_native_error(NativeErrorKind::Type, message)
        .unwrap_or(Value::Undefined)
}

impl ModuleLoader for Fixtures {
    fn normalize(
        &mut self,
        scope: &mut ModuleScope<'_>,
        referrer: &str,
        specifier: &str,
        attributes: &ModuleImportAttributes,
    ) -> Result<String, Value> {
        let referrer = referrer.split('#').next().unwrap_or(referrer);
        let name = resolve(referrer, specifier)
            .ok_or_else(|| type_error(scope, &format!("cannot resolve module '{specifier}'")))?;
        match import_type(attributes) {
            None => Ok(name),
            Some(kind) => Ok(format!("{name}#{kind}")),
        }
    }

    fn load(
        &mut self,
        scope: &mut ModuleScope<'_>,
        name: &str,
        _attributes: &ModuleImportAttributes,
    ) -> Result<ModuleSource, Value> {
        let (file, kind) = match name.split_once('#') {
            Some((file, kind)) => (file, Some(kind)),
            None => (name, None),
        };
        let Some(bytes) = self.0.get(file) else {
            return Err(type_error(scope, &format!("no module fixture '{file}'")));
        };
        match kind {
            None => Ok(ModuleSource::source(bytes.clone())),
            Some("json") => Ok(ModuleSource::Json(bytes.clone())),
            Some("text") => {
                let text = String::from_utf8_lossy(bytes);
                let literal = serde_json::to_string(&text).unwrap_or_default();
                Ok(ModuleSource::source(format!("export default {literal};")))
            }
            // The proposal's value: a view of an immutable buffer.
            Some("bytes") => Ok(ModuleSource::source(format!(
                "export default new Uint8Array(new Uint8Array({bytes:?}).buffer.transferToImmutable());"
            ))),
            Some(kind) => Err(type_error(scope, &format!("unknown module type '{kind}'"))),
        }
    }
}

/// The `type` import attribute.
fn import_type(attributes: &ModuleImportAttributes) -> Option<String> {
    let attribute = attributes
        .effective()?
        .iter()
        .find(|attribute| attribute.key.to_utf8_lossy() == "type")?;
    Some(attribute.value.to_utf8_lossy())
}

/// A fixture's bytes: a string's UTF-8, or a list of bytes.
fn fixture_bytes(body: &Json) -> Option<Vec<u8>> {
    match body {
        Json::String(text) => Some(text.clone().into_bytes()),
        Json::Array(bytes) => bytes
            .iter()
            .map(|byte| byte.as_u64().and_then(|byte| u8::try_from(byte).ok()))
            .collect(),
        _ => None,
    }
}

/// A failed step: the thrown value's type name and a description of it.
struct Failure {
    name: String,
    text: String,
}

impl Failure {
    fn other(text: impl Into<String>) -> Self {
        Failure {
            name: String::new(),
            text: text.into(),
        }
    }
}

struct Case {
    runtime: Runtime,
    context: Context,
    deadline: Rc<Cell<Instant>>,
    budget: Duration,
}

impl Case {
    /// `can_block` is whether `Atomics.wait` may block the main agent (not
    /// under Test262's `CanBlockIsFalse`).
    fn new(can_block: bool, budget: Duration) -> Self {
        let deadline = Rc::new(Cell::new(Instant::now() + budget));
        let runtime = Runtime::with_host(
            DeadlineHost(Rc::clone(&deadline)),
            RuntimeOptions::default(),
        );
        let _ = runtime.set_can_block(can_block);
        let mut context = runtime.context();
        context
            .install_test262_host()
            .expect("the heap accommodates `$262`");
        Case {
            runtime,
            context,
            deadline,
            budget,
        }
    }

    fn arm(&self) {
        self.deadline.set(Instant::now() + self.budget);
    }

    fn string_property(&self, value: &Value, key: &str) -> Option<String> {
        let Value::Object(object) = value else {
            return None;
        };
        let key = self.runtime.intern_property_key(key).ok()?;
        match self.context.get_property(object, &key).ok()? {
            Value::String(text) => Some(text.to_utf8_lossy()),
            _ => None,
        }
    }

    /// The type name of a thrown value, as Test262 defines it: the name of
    /// its constructor, else its `name`.
    fn type_name(&self, thrown: &Value) -> Option<String> {
        let Value::Object(object) = thrown else {
            return None;
        };
        let key = self.runtime.intern_property_key("constructor").ok()?;
        let constructor = self.context.get_property(object, &key).ok()?;
        self.string_property(&constructor, "name")
            .filter(|name| !name.is_empty() && name != "Object")
            .or_else(|| self.string_property(thrown, "name"))
    }

    fn failure(&self, error: RuntimeError) -> Failure {
        match error {
            RuntimeError::Interrupted => Failure::other(DEADLINE_ERROR),
            RuntimeError::Exception(thrown) => {
                self.arm();
                match self.type_name(&thrown) {
                    Some(name) => {
                        let message = self.string_property(&thrown, "message").unwrap_or_default();
                        Failure {
                            text: format!("{name}: {message}"),
                            name,
                        }
                    }
                    None => {
                        let text = self
                            .context
                            .to_js_string(&thrown)
                            .map_or_else(|_| "value".into(), |text| text.to_utf8_lossy());
                        Failure::other(format!("thrown: {text}"))
                    }
                }
            }
            other => Failure::other(other.to_string()),
        }
    }

    fn eval(&self, source: &str) -> Result<Value, Failure> {
        self.arm();
        self.context
            .eval(source)
            .map_err(|error| self.failure(error))
    }

    /// Runs the promise jobs. A job's own exception does not stop the queue.
    fn drain(&self) -> Result<(), Failure> {
        self.arm();
        loop {
            match self.runtime.run_pending_job() {
                Ok(PendingJobOutcome::NoJob) => {
                    if !self.runtime.has_async_waits().unwrap_or(false) {
                        return Ok(());
                    }
                    let left = self
                        .deadline
                        .get()
                        .saturating_duration_since(Instant::now());
                    self.runtime
                        .wait_for_async_waits(Some(left))
                        .map_err(|error| self.failure(error))?;
                }
                Ok(_) | Err(RuntimeError::Exception(_)) => {}
                Err(error) => return Err(self.failure(error)),
            }
            if Instant::now() >= self.deadline.get() {
                return Err(Failure::other(DEADLINE_ERROR));
            }
        }
    }

    /// Compiles `source` without running it.
    fn parse(&self, source: &str, url: &str, module: bool) -> Result<(), Failure> {
        self.arm();
        let parsed = if module {
            self.context
                .compile_module_with_filename(source, url)
                .map(drop)
        } else {
            self.context.compile_with_filename(source, url).map(drop)
        };
        parsed.map_err(|error| self.failure(error))
    }

    /// Runs the test itself, leaving the jobs drained.
    fn execute(&self, source: &str, url: &str, module: bool) -> Result<(), Failure> {
        self.arm();
        if module {
            let promise = self
                .context
                .compile_module_with_filename(source, url)
                .and_then(|compiled| self.context.execute_module(&compiled))
                .map_err(|error| self.failure(error))?;
            let drained = self.drain();
            let Value::Object(promise) = promise else {
                return drained;
            };
            let snapshot = self
                .context
                .promise_snapshot(&promise)
                .map_err(|error| self.failure(error))?;
            match snapshot {
                Some(snapshot) if snapshot.state() == PromiseState::Rejected => {
                    Err(self.failure(RuntimeError::Exception(snapshot.result().clone())))
                }
                Some(snapshot) if snapshot.state() == PromiseState::Pending => {
                    drained?;
                    Err(Failure::other("module evaluation did not settle"))
                }
                _ => drained,
            }
        } else {
            let result = self
                .context
                .compile_with_filename(source, url)
                .and_then(|script| self.context.execute(&script))
                .map(drop)
                .map_err(|error| self.failure(error));
            // As in Lodestone, the checkpoint runs after the script either way
            // and only an async test depends on it.
            let _ = self.drain();
            result
        }
    }
}

fn run(request: &Json) -> Result<(), String> {
    let source = request["source"].as_str().ok_or("missing source")?;
    let url = request["url"].as_str().ok_or("missing url")?;
    let module = request["module"] == true;
    let phase = request["phase"].as_str().unwrap_or("");
    let expected = request["type"].as_str().unwrap_or("");
    let can_block = request["can_block"] != false;
    let budget = request["deadline"]
        .as_u64()
        .map_or(DEADLINE, Duration::from_secs);
    let case = Case::new(can_block, budget);
    // Never execute a parse-negative test. Check early errors independently
    // of linking so a broken fixture cannot masquerade as a parser success.
    if matches!(phase, "parse" | "early" | "resolution") {
        let parsed = case.parse(source, url, module);
        if phase != "resolution" {
            return match parsed {
                Err(e) if e.name == "SyntaxError" && expected == "SyntaxError" => Ok(()),
                Err(e) => Err(format!("parse: {}", e.text)),
                Ok(()) => Err("expected parse error".into()),
            };
        }
        parsed.map_err(|e| format!("early: {}", e.text))?;
    }
    // A parsed module stays registered under its name: the run uses a fresh
    // runtime so that the preflight cannot influence it.
    let case = Case::new(can_block, budget);
    let mut files = HashMap::new();
    if let Some(fixtures) = request["files"].as_object() {
        for (name, body) in fixtures {
            files.insert(name.clone(), fixture_bytes(body).ok_or("invalid fixture")?);
        }
    }
    case.runtime
        .set_module_loader(Fixtures(files))
        .map_err(|e| format!("loader: {e}"))?;
    case.eval(PRELUDE)
        .map_err(|e| format!("prelude: {}", e.text))?;
    for lib in request["harness"].as_array().ok_or("missing harness")? {
        case.eval(lib.as_str().ok_or("invalid include")?)
            .map_err(|e| format!("harness: {}", e.text))?;
    }
    match case.execute(source, url, module) {
        Err(e)
            if matches!(phase, "runtime" | "resolution")
                && !expected.is_empty()
                && e.name == expected =>
        {
            return Ok(());
        }
        Err(e) => return Err(e.text),
        Ok(()) if !phase.is_empty() => return Err(format!("expected {phase} {expected}")),
        Ok(()) => {}
    }
    if request["async"] == true {
        case.drain().map_err(|e| e.text)?;
        if !matches!(
            case.eval("__lode262done"),
            Ok(Value::Int(1) | Value::Float(1.0))
        ) {
            return Err("async failure or missing completion".into());
        }
    }
    Ok(())
}

fn serve() -> io::Result<()> {
    declare_thread_stack(STACK);
    for line in io::stdin().lock().lines() {
        let request: Json = serde_json::from_str(&line?)?;
        let error = run(&request)
            .err()
            .map(|s| s.chars().take(240).collect::<String>());
        let mut out = io::stdout().lock();
        writeln!(out, "{}", json!({ "error": error }))?;
        out.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(serve)?
        .join()
        .expect("test worker")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(extra: Json) -> Result<(), String> {
        let mut request = json!({
            "source": "", "url": "https://test262.invalid/test/a/main.js",
            "harness": [], "files": {}, "module": false, "async": false,
        });
        for (key, value) in extra.as_object().expect("an object") {
            request[key] = value.clone();
        }
        run(&request)
    }

    #[test]
    fn negative_phases_compare_the_type_name() {
        let parse =
            json!({"source": "$DONOTEVALUATE(); var 1;", "phase": "parse", "type": "SyntaxError"});
        assert_eq!(request(parse), Ok(()));
        let accepted = json!({"source": "throw 1", "phase": "parse", "type": "SyntaxError"});
        assert_eq!(request(accepted), Err("expected parse error".into()));
        let runtime = json!({"source": "null.x", "phase": "runtime", "type": "TypeError"});
        assert_eq!(request(runtime), Ok(()));
        let custom =
            json!({"source": "function E(){}; throw new E", "phase": "runtime", "type": "E"});
        assert_eq!(request(custom), Ok(()));
    }

    #[test]
    fn async_completes_exactly_once() {
        let once = "Promise.resolve().then(() => print('Test262:AsyncTestComplete'))";
        assert_eq!(request(json!({"source": once, "async": true})), Ok(()));
        let twice = "print('Test262:AsyncTestComplete'); print('Test262:AsyncTestComplete')";
        assert!(request(json!({"source": twice, "async": true})).is_err());
        assert!(request(json!({"source": "1", "async": true})).is_err());
    }

    #[test]
    fn modules_resolve_fixtures_by_url() {
        let files = json!({"https://test262.invalid/test/a/b_FIXTURE.js": "export default 2;"});
        let ok = json!({"module": true, "files": files,
            "source": "import b from './b_FIXTURE.js'; if (b !== 2) throw new Error"});
        assert_eq!(request(ok), Ok(()));
        let missing = json!({"module": true, "source": "import './nope.js'",
            "phase": "resolution", "type": "TypeError"});
        assert_eq!(request(missing), Ok(()));
    }

    #[test]
    fn typed_imports_load_json_text_and_bytes() {
        let files = json!({
            "https://test262.invalid/test/a/j_FIXTURE.json": "{\"a\": 1}",
            "https://test262.invalid/test/a/t_FIXTURE": "one\n\"two\"",
            "https://test262.invalid/test/a/b_FIXTURE.bin": [137, 0, 255],
        });
        let source = "import j from './j_FIXTURE.json' with { type: 'json' };
            import t from './t_FIXTURE' with { type: 'text' };
            import b from './b_FIXTURE.bin' with { type: 'bytes' };
            if (j.a !== 1 || t !== 'one\\n\"two\"' || b.join() !== '137,0,255')
                throw new Error(String([j.a, t, b]))";
        let request_value = json!({"module": true, "files": files, "source": source});
        assert_eq!(request(request_value), Ok(()));
    }

    #[test]
    fn a_deferred_module_evaluates_on_first_use() {
        let files = json!({"https://test262.invalid/test/a/b_FIXTURE.js":
            "globalThis.ran = true; export const x = 1;"});
        let source = "import defer * as ns from './b_FIXTURE.js';
            if (globalThis.ran) throw new Error('evaluated early');
            if (ns.x !== 1 || !globalThis.ran) throw new Error('not evaluated')";
        let deferred = json!({"module": true, "files": files, "source": source});
        assert_eq!(request(deferred), Ok(()));
        let phase = json!({"module": true, "files": files, "phase": "resolution",
            "type": "SyntaxError", "source": "import source b from './b_FIXTURE.js'"});
        assert_eq!(request(phase), Ok(()));
    }

    #[test]
    fn detach_array_buffer_empties_views() {
        let source = "const b = new ArrayBuffer(8), v = new DataView(b, 4), t = new Int8Array(b);
            $262.detachArrayBuffer(b);
            if (b.byteLength !== 0 || t.length !== 0) throw new Error('still attached');
            if (v.byteLength !== 0 || v.byteOffset !== 0) throw new Error('still a view')";
        assert_eq!(request(json!({"source": source})), Ok(()));
    }

    #[test]
    fn an_agent_shares_memory_and_reports() {
        let source = "const bytes = new Int32Array(new SharedArrayBuffer(8));
            $262.agent.start(`$262.agent.receiveBroadcast(function (sab) {
                const view = new Int32Array(sab);
                Atomics.wait(view, 0, 0);
                $262.agent.report(Atomics.load(view, 1));
                $262.agent.leaving();
            });`);
            $262.agent.broadcast(bytes.buffer);
            Atomics.store(bytes, 1, 42);
            while (Atomics.notify(bytes, 0) !== 1) $262.agent.sleep(1);
            let report;
            while ((report = $262.agent.getReport()) === null) $262.agent.sleep(1);
            if (report !== '42') throw new Error(report)";
        assert_eq!(request(json!({"source": source})), Ok(()));
    }

    #[test]
    fn an_asynchronous_wait_is_notified_or_times_out() {
        let source = "const view = new Int32Array(new SharedArrayBuffer(8));
            const notified = Atomics.waitAsync(view, 0, 0);
            const timed = Atomics.waitAsync(view, 1, 0, 5);
            if (Atomics.notify(view, 0) !== 1) throw new Error('not queued');
            Promise.all([notified.value, timed.value]).then(([a, b]) => {
                if (a === 'ok' && b === 'timed-out') print('Test262:AsyncTestComplete');
            });";
        assert_eq!(request(json!({"source": source, "async": true})), Ok(()));
    }

    #[test]
    fn a_looping_script_meets_the_deadline() {
        let loops = json!({"source": "for(;;){}"});
        assert_eq!(request(loops), Err(DEADLINE_ERROR.into()));
    }
}
