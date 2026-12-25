//! The array methods that call a function per element, which the interpreter
//! walks in its own loop: order, holes, changes during the walk, species,
//! exceptions, the stack they show, and callbacks that are not plain
//! functions.
//!
//! Each program answers with a string. Run with `--features gc-stress` this
//! also checks the roots.

use quickjs_oxide::engine::api::core::{Runtime, Value};
use quickjs_oxide_host::SystemHost;

fn check(source: &str, expected: &str) {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    let result = context
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error:?}"));
    let Value::String(text) = result else {
        panic!("{source}: {result:?}");
    };
    assert_eq!(text.to_utf8_lossy(), expected, "{source}");
}

#[test]
fn arguments_results_and_this() {
    for (source, expected) in [
        (
            "let s = 0; [1, 2, 3].forEach((x, i, a) => s += x * i + a.length); String(s)",
            "17",
        ),
        (
            "var o = []; [1].forEach(function () { o.push(this.q) }, {q: 4});
             [1].forEach(function () { o.push(typeof this) }, 5);
             [1].forEach(function () { 'use strict'; o.push(typeof this) }, 5); o.join()",
            "4,object,number",
        ),
        (
            "(a => a.map(x => x * 2))([1, 2]) + '|' + (a => a.filter(x => x > 1))([1, 2, 3])",
            "2,4|2,3",
        ),
        (
            "[[1, 2, 3].reduce((a, b) => a + b, 10), [1, 2, 3].reduceRight((a, b) => a + '-' + b),
              [].reduce((a, b) => a, 3), [1, 2].some(x => x > 1), [1, 2].every(x => x > 1),
              [].some(x => 1), [].every(x => 0), [1, 2, 3].findLast(x => x < 3),
              [1, 2].findLastIndex(x => x > 5), [1].find(x => 0)].join()",
            "16,3-2-1,3,true,false,false,true,2,-1,",
        ),
        (
            "[7].map(function () { return arguments.length + ':' + arguments[2] })
             + [7].map((...a) => a.length) + [7].map((a, b, c, d) => [a, b, c + '', d].join())",
            "3:737,0,7,",
        ),
        (
            "Array.prototype.map.call({length: 2, 0: 1, 1: 2}, x => x + 1)
             + '|' + Array.prototype.map.apply([1], [x => x])",
            "2,3|1",
        ),
    ] {
        check(source, expected);
    }
}

#[test]
fn holes_and_changes_during_the_walk() {
    for (source, expected) in [
        (
            "let c = 0, b = [1, , 3].map(x => { c++; return x }); [c, 1 in b, b.length].join()",
            "2,false,3",
        ),
        ("String([1, , 3].findIndex(x => x === undefined))", "1"),
        (
            "Array.prototype[1] = 'P'; let c = []; [1, , 3].forEach(x => c.push(x)); c.join()",
            "1,P,3",
        ),
        (
            "let a = [1, 2, 3, 4], c = []; a.forEach(x => { c.push(x); a.pop() }); c.join()",
            "1,2",
        ),
        (
            "let a = [1, 2], c = 0; a.forEach(x => { c++; a.push(x) }); c + ',' + a.length",
            "2,4",
        ),
        (
            "let n = 0; new Array(100000).forEach(() => n++); String(n)",
            "0",
        ),
    ] {
        check(source, expected);
    }
}

#[test]
fn species_and_exceptions() {
    for (source, expected) in [
        (
            "class A extends Array {} let a = new A(1, 2, 3);
             (a.map(x => x) instanceof A) + a.filter(x => x > 1).constructor.name",
            "trueA",
        ),
        (
            "let a = [1, 2], z = 0;
             a.constructor = {[Symbol.species]: function () { return Object.freeze([]) }};
             try { a.filter(x => { z++; return true }) } catch (e) { z + e.name }",
            "1TypeError",
        ),
        (
            "let n = 0; for (let i = 0; i < 5; i++)
               try { [1, 2, 3].forEach(x => { if (x == 2) throw i }) } catch (e) { n += e }
             String(n)",
            "10",
        ),
        (
            "let l = []; [1, 2].forEach(x => {
               try { [1].map(() => { throw x }) } catch (e) { l.push(e) } finally { l.push('f') }
             }); l.join()",
            "1,f,2,f",
        ),
        (
            "let l = []; for (let f of [() => [].reduce(x => x), () => [1].map(3),
               () => [1].forEach(), () => [1].map(class {})])
               try { f() } catch (e) { l.push(e.name) } l.join()",
            "TypeError,TypeError,TypeError,TypeError",
        ),
        (
            "let d = 0; function f() { if (++d < 1500) [1].forEach(f) } f(); String(d)",
            "1500",
        ),
    ] {
        check(source, expected);
    }
}

#[test]
fn the_method_is_on_the_stack_of_its_callback() {
    check(
        "function outer() { [1, 2].forEach(function cb(x) { if (x == 2) throw new Error }) }
         try { outer() } catch (e) {
           e.stack.trim().split('\\n').slice(1, 4).map(l => l.trim().split(' ')[1]).join()
         }",
        "cb,forEach,outer",
    );
}

#[test]
fn callbacks_of_other_kinds() {
    for (source, expected) in [
        (
            "[1, 2].map(function* (x) { yield x }).map(g => [...g]).join()",
            "1,2",
        ),
        (
            "function* g() { yield* [1, 2, 3].map(x => x + 1).filter(x => x > 2) } [...g()].join()",
            "3,4",
        ),
        (
            "['1', '2'].map(Number).join() + [1].map(function (x) { return this.k + x }.bind({k: 5}))",
            "1,26",
        ),
        ("[1, 2].map(x => eval('x + 1')).join()", "2,3"),
        (
            "[1, 2].map(async x => x)[1] instanceof Promise ? 'promise' : ''",
            "promise",
        ),
        (
            "[1, 2].map(x => [3, 4].map(y => [x, y].reduce((a, b) => a * b, 1))).join()",
            "3,4,6,8",
        ),
        (
            "let a = []; for (let i = 0; i < 2000; i++) a.push({i});
             String(a.map(o => ({v: o.i})).filter(o => o.v % 2).reduce((s, o) => s + o.v, 0))",
            "1000000",
        ),
    ] {
        check(source, expected);
    }
}

/// jQuery finds duplicates by the calls with one value twice.
#[test]
fn a_comparator_is_called_for_the_same_value_too() {
    for (source, expected) in [
        (
            "let o = {}, n = 0; [o, o].sort((x, y) => { n += x === y; return 0 }); String(n)",
            "1",
        ),
        (
            "let n = 0; [1, 1].sort(() => { n++; return 0 }); String(n)",
            "1",
        ),
        (
            "let n = 0; [2, 2].toSorted(() => { n++; return 0 }); String(n)",
            "1",
        ),
    ] {
        check(source, expected);
    }
}

/// webpack writes its large chunks as `Array(462).concat([...])` and reads them with `for-in`.
#[test]
fn for_in_goes_past_the_holes_that_concat_leaves() {
    for (source, expected) in [
        (
            "let k = []; for (let i in Array(1).concat([1])) k.push(i); k.join()",
            "1",
        ),
        (
            "let k = []; for (let i in [5].concat(Array(2), [6, 7])) k.push(i); k.join()",
            "0,3,4",
        ),
        (
            "let k = []; for (let i in Array(462).concat([1, 2])) k.push(i); k.join()",
            "462,463",
        ),
        (
            "let a = Array(2).concat([1]); a.x = 1; let k = []; for (let i in a) k.push(i); k.join()",
            "2,x",
        ),
    ] {
        check(source, expected);
    }
}
