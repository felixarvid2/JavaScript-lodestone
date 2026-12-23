//! `eval` and `Function` keep the code of a source they have compiled. Running
//! it again must look like compiling it again.

use quickjs_oxide::engine::api::core::{Runtime, Value};
use quickjs_oxide_host::SystemHost;

fn check(source: &str) {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    let result = context
        .eval(source)
        .unwrap_or_else(|error| panic!("{error}: {source}"));
    assert!(matches!(result, Value::Bool(true)), "{source}");
}

#[test]
fn each_run_makes_its_own_functions_and_objects() {
    check(
        "let a = [], f = []; for (let i = 0; i < 3; i++) {
             a.push(eval('({})')); f.push(new Function('return 1')); f.push(eval('(x => x)'));
         }
         new Set(a).size === 3 && new Set(f).size === 6",
    );
}

#[test]
fn a_direct_eval_reads_the_scope_it_runs_in() {
    check(
        "function f(x) { return eval('x + 1') }
         function g(x) { const inner = eval('() => x'); if (x) g(x - 1); return inner() === x }
         function h(n) { var v = n; return eval('n ? h(n - 1) + v : v') }
         f(1) === 2 && f(2) === 3 && g(3) && h(3) === 6",
    );
}

#[test]
fn a_template_object_belongs_to_one_parse() {
    check(
        "const tag = s => s; let t = [];
         for (let i = 0; i < 2; i++) t.push(eval('tag`a`'), new Function('tag', 'return tag`a`')(tag));
         new Set(t).size === 4",
    );
}

#[test]
fn a_kept_source_survives_collections() {
    check(
        "let s = 0; for (let i = 0; i < 2000; i++) {
             s += eval('var o = {key: \"value\"}; o.key.length');
             new Function('return [1, 2, 3]')(); new Array(1000);
         }
         s === 10000",
    );
}
