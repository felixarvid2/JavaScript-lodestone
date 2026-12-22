//! Functions compiled when they are first called behave as if compiled with
//! their script. With `--features lazy-stress` every function that can be is.

use quickjs_oxide::engine::api::core::{Runtime, Value};

/// Makes a function long enough not to be compiled at once.
const PAD: &str = "/* padding padding padding padding padding padding padding padding \
     padding padding padding padding padding padding padding padding */";

fn eval(source: &str) -> String {
    let runtime = Runtime::new();
    let context = runtime.new_context().unwrap();
    let source = source.replace("PAD", PAD);
    match context.eval(&source) {
        Ok(Value::String(text)) => text.to_utf8_lossy(),
        Ok(value) => format!("{value:?}"),
        Err(error) => format!("threw {error:?}"),
    }
}

#[track_caller]
fn check(source: &str, expected: &str) {
    assert_eq!(eval(source), expected, "{source}");
}

#[test]
fn arguments_receiver_and_new_target_reach_the_code() {
    check(
        "function f(a, b = a + 1, ...rest) { PAD return [this === globalThis, a, b, rest.length, \
         arguments.length, new.target === f].join() }
         [f(1), f(1, 2, 3, 4), f.call(5, 6), new f(9) instanceof f, f.length, f.name].join(' ')",
        "true,1,2,0,1,false true,1,2,2,4,false false,6,7,0,1,false true 1 f",
    );
    check(
        "function g() { 'use strict'; PAD return typeof this } [g(), g.call(5)].join()",
        "undefined,number",
    );
    check(
        "function g(a, b) { PAD arguments[0] = 7; return [a, b, arguments[2]].join() } g(1, 2, 3)",
        "7,2,3",
    );
}

#[test]
fn captures_are_shared_with_the_functions_around() {
    check(
        "function outer() { PAD let count = 0; const inc = () => { PAD return ++count };
           function get() { PAD return count } inc(); inc(); return get }
         const a = outer(), b = outer(); [a(), a(), b()].join()",
        "2,2,2",
    );
    check(
        "var o = { x: 1, m() { PAD return () => { PAD return this.x + arguments.length } } };
         '' + o.m(1, 2)()",
        "3",
    );
    check(
        "function f() { function g() { PAD return late } try { g() } catch (e) { return e.name }
           let late = 1 } f()",
        "ReferenceError",
    );
    check(
        "const c = 1; function f() { PAD c = 2 } try { f() } catch (e) { e.name + ':' + c }",
        "TypeError:1",
    );
    check(
        "var fact = function self(n) { PAD return n < 2 ? 1 : n * self(n - 1) }; fact(5) + fact.name",
        "120self",
    );
}

#[test]
fn generators_accessors_and_methods_start_at_the_call() {
    check(
        "var o = { *g(n) { PAD for (let i = 0; i < n; i++) yield i }, get p() { PAD return 4 },
           set p(v) { PAD this.q = v } };
         o.p = 9; [...o.g(3), o.p, o.q].join()",
        "0,1,2,4,9",
    );
    check(
        "class A { m() { PAD return 2 } static s() { PAD return new this().m() } }
         class B extends A { m() { PAD return super.m() * 3 } } [B.s(), new B().m()].join()",
        "6,6",
    );
}

#[test]
fn early_errors_stay_early() {
    for body in [
        "let a; let a;",
        "return 1 +;",
        "break;",
        "'use strict'; with (a) {}",
        "'use strict'; 010",
        "let b; { var b }",
        "a => { let a; let a }",
        "await x",
        "/(/",
        "x: x: ;",
        "super.x",
    ] {
        let result = eval(&format!("0; function f() {{ PAD {body} }}"));
        assert!(
            result.contains("SyntaxError") || result.starts_with("threw"),
            "{body}: {result}"
        );
    }
}

#[test]
fn names_that_an_object_may_hold_are_found() {
    check(
        "function f(o) { with (o) { return (function () { PAD return x })() } } f({ x: 'with' })",
        "with",
    );
    check(
        "function f() { eval('var x = \"eval\"'); return (function () { PAD return x })() } f()",
        "eval",
    );
    check("function f(q) { PAD return eval('q + 1') } '' + f(3)", "4");
    check(
        "(0, eval)('(function (a) { PAD return a + 1 })')(1) + ''",
        "2",
    );
    check(
        "new Function('a', 'PAD return (function () { PAD return a })()')('in') ",
        "in",
    );
}

#[test]
fn source_text_and_positions_are_the_scripts() {
    check(
        "function f(a) { PAD\n  return 1 }\nf(); f.toString() === 'function f(a) { PAD\\n  return 1 }' ? 'same' : f.toString()",
        "same",
    );
    let trace = eval(
        "\n\nfunction thrower() { PAD\n\n  throw new Error('x') }\ntry { thrower() } catch (e) { e.stack }",
    );
    assert!(
        trace.contains("thrower") && trace.contains(":5:"),
        "{trace}"
    );
}

#[test]
fn a_running_function_can_be_called_again_while_compiled() {
    check(
        "function f(n) { PAD return n ? f(n - 1) + 1 : 0 } '' + f(50)",
        "50",
    );
    // The receiver of the first call and a stack overflow at the entry.
    check(
        "function deep() { PAD return deep() } try { deep() } catch (e) { e.name }",
        "InternalError",
    );
}
