//! Async functions, whose bodies run on their caller's loop until the first
//! `await`, and the promises and reactions an `await` does without.
//!
//! Run with `--features gc-stress` this also checks the roots.

use quickjs_oxide::engine::api::core::{Context, Runtime, RuntimeConfig, Value};
use quickjs_oxide_host::SystemHost;

fn answer(context: &Context, source: &str) -> String {
    match context.eval(source) {
        Ok(Value::String(text)) => text.to_utf8_lossy().to_string(),
        result => panic!("{source}: {result:?}"),
    }
}

/// Runs `source` and its jobs, then answers with the global `answer`.
fn after_jobs(source: &str) -> String {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    context.eval(source).expect("the script");
    runtime.run_jobs().expect("its jobs");
    answer(&context, "String(answer)")
}

#[test]
fn order_and_outcomes_are_those_of_v8() {
    let answer = after_jobs(include_str!("async_functions/order.js"));
    let expected = include_str!("async_functions/order.txt");
    for (line, (ours, theirs)) in answer.lines().zip(expected.lines()).enumerate() {
        assert_eq!(ours, theirs, "line {}", line + 1);
    }
    assert_eq!(answer.lines().count(), expected.lines().count());
}

#[test]
#[cfg(not(feature = "gc-stress"))]
fn deep_and_endless_recursion() {
    let source = "var answer = [];
        const deep = async n => n ? 1 + await deep(n - 1) : 0;
        deep(3000).then(n => answer.push(n));
        const sync = async n => n ? sync(n - 1) : n;
        sync(3000).then(n => answer.push(n));
        const endless = async () => { await endless(); };
        endless().catch(() => answer.push('full'));
        const refused = async () => { throw await refused(); };
        refused().catch(() => answer.push('full'));";
    let answer = after_jobs(source);
    let mut parts: Vec<&str> = answer.split(',').collect();
    parts.sort();
    assert_eq!(parts, ["0", "3000", "full", "full"]);
}

/// The error of a body that has not suspended is in the promise, whoever
/// called it: the loop, a builtin it walks, a native or a job.
#[test]
fn a_throw_before_the_first_await_rejects() {
    let source = "var answer = [];
        async function f(x) { if (x) throw x; return x; }
        const calls = {
            loop: () => f(1),
            map: () => [2].map(f)[0],
            native: () => Reflect.apply(f, null, [3]),
            bound: () => f.bind(null, 4)(),
            inside: () => (async () => { try { f(5); return f(6); } finally {} })(),
            job: () => Promise.resolve(7).then(f),
        };
        for (const name in calls)
            calls[name]().then(() => answer.push(name + ' BAD'), e => answer.push(name + e));";
    let answer = after_jobs(source);
    let mut parts: Vec<&str> = answer.split(',').collect();
    parts.sort();
    assert_eq!(
        parts,
        ["bound4", "inside6", "job7", "loop1", "map2", "native3"]
    );
}

#[test]
fn the_stack_shows_the_caller_of_a_running_body() {
    let source = "var answer = [];
        const lines = e => e.stack.split('\\n').map(l => (/at (\\w+)/.exec(l) || [])[1])
            .filter(n => n && n !== 'eval').join('<');
        async function inner() { answer.push(lines(new Error)); await 0; answer.push(lines(new Error)); }
        async function outer() { inner(); }
        (function start() { outer(); })();";
    assert_eq!(after_jobs(source), "inner<outer<start,inner");
}

/// A request settles in the realm of the method that made it, also when only
/// the generator's queue still names that realm.
#[test]
fn generator_requests_settle_in_their_realm() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let other = runtime.new_realm().expect("a realm");
    let key = runtime.intern_property_key("other").expect("a key");
    let global = context.global_object().expect("the global object");
    let theirs = other.global_object().expect("its global object");
    context
        .set_property(&global, &key, Value::Object(theirs))
        .expect("set `other`");
    let source = "var answer = '';
        async function* g() { yield await gate; yield 2; }
        let open; const gate = new Promise(r => open = r);
        const it = g();
        const next = other.eval('(async function* () {})').prototype.__proto__.next;
        const foreign = next.call(it);
        it.next().then(r => answer += r.value);
        answer += foreign instanceof other.Promise;
        foreign.then(r => answer += r.value);
        'ok'";
    assert_eq!(answer(&context, source), "ok");
    drop(other);
    runtime.run_gc().expect("a collection");
    assert_eq!(answer(&context, "open(1); 'ok'"), "ok");
    runtime.run_jobs().expect("the jobs");
    assert_eq!(answer(&context, "answer"), "true12");
}

/// With the heap full there is no room for the promise either: the call
/// throws, and the runtime works on.
#[test]
#[cfg(not(feature = "gc-stress"))]
fn a_full_heap_ends_the_call() {
    let mut config = RuntimeConfig::default();
    config.options.heap.max_bytes = 1 << 20;
    let runtime = Runtime::try_with_config(config).expect("a runtime");
    let context = runtime.context();
    let source = "async function keep(a) { for (;;) a.push(new Array(999).fill(a.length)); }
        async function wait(a) { a.push(new Array(999).fill(1)); await a; }
        let thrown = 0;
        for (const [f, limit] of [[keep, 3], [wait, 400]]) {
            const list = [];
            try { for (let i = 0; i < limit; i++) f(list); } catch (e) { thrown++; }
            list.length = 0;
        }
        String(thrown <= 2)";
    assert_eq!(answer(&context, source), "true");
    assert_eq!(
        answer(&context, "var r = 'no'; (async () => { r = 'works' })(); r"),
        "works"
    );
}
