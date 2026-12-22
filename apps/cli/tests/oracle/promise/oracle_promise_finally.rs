use crate::runtime_observation::eval;
use crate::runtime_observation::host_runtime_context;
use quickjs_oxide::engine::api::core::Value;

const FIXTURE: &str = include_str!("../../fixtures/inputs/r3o_promise_finally.js");
const EXPECTED: &str =
    include_str!("../../fixtures/expected/r3o_promise_finally.quickjs-2026-06-04.txt");

#[test]
fn promise_finally_matches_pinned_quickjs() {
    let (runtime, mut context) = host_runtime_context();

    // QuickJS's `finally` takes `undefined`, not `%Promise%`, as the default
    // species (QUICKJS-SPEC-046), and the fixture expects the TypeError that
    // follows. That one check is left out here; the test below states what
    // the specification requires instead.
    let call = "\n    .then(checkUndefinedConstructorCallableFinally)";
    assert_eq!(FIXTURE.matches(call).count(), 1);
    drop(eval(&mut context, &FIXTURE.replace(call, "")));
    runtime.run_gc().unwrap();
    while runtime.is_job_pending().expect("runtime state") {
        runtime.run_gc().unwrap();
        assert!(runtime.execute_pending_job().unwrap().executed());
        runtime.run_gc().unwrap();
    }

    let Value::String(transcript) = eval(&mut context, "r3oTranscript.join('\\n') + '\\n'") else {
        panic!("R3o Promise.finally transcript was not a string");
    };
    let expected = EXPECTED
        .lines()
        .filter(|line| !line.starts_with("undefined-constructor="))
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    assert_eq!(transcript.to_utf8_lossy(), expected);
}

#[test]
fn finally_defaults_to_the_intrinsic_promise_species() {
    let (runtime, mut context) = host_runtime_context();

    drop(eval(
        &mut context,
        "var result = 0;\n\
         var source = Promise.resolve(42);\n\
         source.constructor = undefined;\n\
         source.finally(function () {}).then(function (value) { result = value; });",
    ));
    while runtime.is_job_pending().expect("runtime state") {
        assert!(runtime.execute_pending_job().unwrap().executed());
    }
    assert_eq!(eval(&mut context, "result === 42"), Value::Bool(true));
}
