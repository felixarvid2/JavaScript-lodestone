//! Several realms in one runtime, through the embedding API.

use quickjs_oxide::engine::api::core::{Context, Runtime, RuntimeConfig, Value};

/// A runtime, its first realm and another whose global is `other` in the
/// first.
fn two_realms() -> (Runtime, Context, Context) {
    let runtime = Runtime::new();
    let context = runtime.context();
    let other = runtime.new_realm().expect("a realm");
    let global = other.global_object().expect("its global object");
    let key = runtime.intern_property_key("other").expect("a key");
    let target = context.global_object().expect("the global object");
    context
        .set_property(&target, &key, Value::Object(global))
        .expect("set `other`");
    (runtime, context, other)
}

fn check(context: &Context, source: &str) {
    match context.eval(source) {
        Ok(Value::Bool(true)) => {}
        result => panic!("{source}: {result:?}"),
    }
}

#[test]
fn realms_have_their_own_intrinsics_and_share_symbols() {
    let (_runtime, context, other) = two_realms();
    check(&context, "other !== globalThis && other.Array !== Array");
    check(
        &context,
        "Symbol.for('a') === other.Symbol.for('a') && Symbol.iterator === other.Symbol.iterator",
    );
    check(&context, "var x = 1; other.x === undefined");
    check(&other, "typeof x === 'undefined'");
}

#[test]
fn functions_run_in_their_own_realm() {
    let (_runtime, context, other) = two_realms();
    other
        .eval(
            "var mine = 1;
             function read() { return mine; }
             function make() { return [1, 2]; }
             function fail() { null.x; }
             function receiver() { return this; }
             function Point() {}
             var tag = (s) => s;
             function site() { return tag`a`; }",
        )
        .expect("definitions");
    check(&context, "var mine = 2; other.read() === 1");
    check(
        &context,
        "Object.getPrototypeOf(other.make()) === other.Array.prototype",
    );
    check(&context, "other.receiver() === other");
    check(&context, "other.receiver.call(null) === other");
    check(
        &context,
        "try { other.fail(); false } catch (e) { e instanceof other.TypeError && !(e instanceof TypeError) }",
    );
    check(
        &context,
        "try { other.Array.prototype.forEach.call([1], 2); false } catch (e) { e.constructor === other.TypeError }",
    );
    check(
        &context,
        "Object.getPrototypeOf(new other.Point()) === other.Point.prototype",
    );
    check(&context, "other.site() === other.site()");
    check(&context, "mine === 2");
}

#[test]
fn a_constructor_takes_its_default_prototype_from_new_targets_realm() {
    let (_runtime, context, _other) = two_realms();
    for name in [
        "Array",
        "ArrayBuffer",
        "Boolean",
        "Date",
        "Error",
        "TypeError",
        "Map",
        "Number",
        "Object",
        "RegExp",
        "Set",
        "String",
        "Uint8Array",
        "WeakMap",
        "WeakRef",
        "Promise",
        "DataView",
    ] {
        let argument = match name {
            "DataView" => "new ArrayBuffer(1)",
            "Promise" => "() => {}",
            "WeakRef" => "{}",
            _ => "",
        };
        check(
            &context,
            &format!(
                "(() => {{ var T = new other.Function(); T.prototype = 1;
                 return Object.getPrototypeOf(Reflect.construct({name}, [{argument}], T))
                     === other.{name}.prototype; }})()"
            ),
        );
    }
    check(
        &context,
        "var F = new other.Function(); F.prototype = null;
         Object.getPrototypeOf(new F()) === other.Object.prototype",
    );
}

#[test]
fn array_species_of_another_realm_is_ignored() {
    let (_runtime, context, _other) = two_realms();
    check(
        &context,
        "var a = []; a.constructor = other.Array;
         Object.getPrototypeOf(a.map((x) => x)) === Array.prototype",
    );
    check(
        &context,
        "Object.getPrototypeOf(Array.prototype.slice.call(new other.Array())) === Array.prototype",
    );
}

#[test]
fn suspended_functions_and_jobs_keep_their_realm() {
    let (runtime, context, other) = two_realms();
    other
        .eval(
            "var mine = 'other';
             function* numbers() { yield mine; yield []; }
             async function later() { await 0; return [mine]; }",
        )
        .expect("definitions");
    context
        .eval(
            "var mine = 'main', seen;
             var it = other.numbers();
             var first = it.next().value, second = it.next().value;
             other.later().then((v) => { seen = v; });",
        )
        .expect("calls");
    runtime.run_jobs().expect("jobs");
    check(
        &context,
        "first === 'other' && second instanceof other.Array",
    );
    check(
        &context,
        "seen instanceof other.Array && seen[0] === 'other'",
    );
    check(
        &context,
        "Object.getPrototypeOf(other.eval('(function*(){})').prototype) === other.eval('Object.getPrototypeOf(function*(){}).prototype')",
    );
}

#[test]
fn a_value_compiled_in_one_realm_runs_there_from_another() {
    let (_runtime, context, other) = two_realms();
    let script = other
        .compile("var where = 'other'; where")
        .expect("a script");
    context.execute(&script).expect("run");
    check(&other, "where === 'other'");
    check(
        &context,
        "other.where === 'other' && typeof where === 'undefined'",
    );
}

#[test]
fn arguments_and_literals_belong_to_the_running_realm() {
    let (_runtime, context, other) = two_realms();
    let shapes = "function f() { return arguments; }
         function g() { 'use strict'; return arguments; }
         [f(1), g(1), {a: 1}, [1], /a/, function () {}, (x) => x]";
    for realm in [&context, &other, &context] {
        check(
            realm,
            &format!(
                "(() => {{ {shapes}.forEach((v) => {{
                     var p = Object.getPrototypeOf(v);
                     var own = [Object.prototype, Array.prototype, RegExp.prototype,
                                Function.prototype];
                     if (!own.includes(p)) throw new Error(String(v));
                 }}); return true; }})()"
            ),
        );
    }
}

#[test]
fn deferred_builtins_stay_in_their_realm() {
    let runtime = Runtime::try_with_config(RuntimeConfig::low_memory()).expect("a runtime");
    let context = runtime.context();
    let other = runtime.new_realm().expect("a realm");
    let key = runtime.intern_property_key("main").expect("a key");
    let target = other.global_object().expect("the global object");
    let main = context.global_object().expect("the global object");
    other
        .set_property(&target, &key, Value::Object(main))
        .expect("set `main`");
    // The other realm is the first to read the method.
    check(
        &other,
        "Object.getPrototypeOf(main.Math.max) === main.Function.prototype",
    );
    check(
        &context,
        "Object.getPrototypeOf(Math.max) === Function.prototype",
    );
}
