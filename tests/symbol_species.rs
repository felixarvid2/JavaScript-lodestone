//! `Symbol.species`: the methods that create through `ArraySpeciesCreate`,
//! `SpeciesConstructor` and `TypedArraySpeciesCreate`, the intrinsic cases
//! that skip the lookups, and what turns the skipping off.
//!
//! Each program answers with a string. Run with `--features gc-stress` this
//! also checks the roots of every species path.

use quickjs_oxide::engine::api::core::{Runtime, Value};
use quickjs_oxide_host::SystemHost;

fn check(source: &str, expected: &str) {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    let result = context
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error:?}"));
    while runtime.is_job_pending().expect("runtime state") {
        assert!(runtime.execute_pending_job().unwrap().executed());
    }
    let result = match result {
        // A program that waits for jobs answers with a function.
        Value::String(text) => text,
        _ => match context.eval("answer()").expect("answer") {
            Value::String(text) => text,
            other => panic!("{source}: {other:?}"),
        },
    };
    assert_eq!(result.to_utf8_lossy(), expected, "{source}");
}

#[test]
fn array_methods_construct_through_species() {
    check(
        "class A extends Array {}
         var a = A.from([1, [2]]);
         [a.map(x => x), a.filter(x => true), a.slice(), a.splice(0, 1), a.concat(3),
          a.flat(), a.flatMap(x => x)]
             .map(r => r instanceof A).join()",
        "true,true,true,true,true,true,true",
    );
    // The species result is a plain object, defined element by element.
    check(
        "var a = [1, 2, 3];
         a.constructor = { [Symbol.species]: function (n) { return { asked: n }; } };
         JSON.stringify([a.slice(1), a.map(x => x * 2), a.filter(x => x > 2)])",
        r#"[{"0":2,"1":3,"asked":2,"length":2},{"0":2,"1":4,"2":6,"asked":3},{"0":3,"asked":0}]"#,
    );
}

#[test]
fn every_change_to_an_intrinsic_lookup_is_seen() {
    for change in [
        "a.constructor = C;",
        "Object.setPrototypeOf(a, Object.create(Array.prototype, { constructor: { value: C } }));",
        "Array.prototype.constructor = C;",
        "Object.defineProperty(Array.prototype, 'constructor', { get: () => C });",
        "delete Array.prototype.constructor; Object.prototype.constructor = C;",
        "Object.defineProperty(Array, Symbol.species, { get: () => C[Symbol.species] });",
        "delete Array[Symbol.species]; Function.prototype[Symbol.species] = C[Symbol.species];",
    ] {
        check(
            &format!(
                "var C = {{ [Symbol.species]: function () {{ return {{ made: 'C' }}; }} }};
                 var a = [1]; a.map(x => x); {change}
                 String(a.map(x => x).made)"
            ),
            "C",
        );
    }
    check(
        "var a = [1]; Array.prototype.constructor = undefined;
         String(Array.isArray(a.map(x => x)))",
        "true",
    );
}

#[test]
fn typed_arrays_and_buffers_construct_through_species() {
    check(
        "class U extends Uint8Array {}
         var u = new U([1, 2, 3]);
         [u.map(x => x), u.filter(x => true), u.slice(), u.subarray(1)]
             .map(r => r instanceof U).join()",
        "true,true,true,true",
    );
    check(
        "class B extends ArrayBuffer {}
         class S extends SharedArrayBuffer {}
         [new B(4).slice() instanceof B, new S(4).slice() instanceof S].join()",
        "true,true",
    );
    check(
        "var u = new Uint8Array([1]);
         u.constructor = { [Symbol.species]: BigInt64Array };
         try { u.slice(); 'none' } catch (error) { error.constructor.name }",
        "TypeError",
    );
    // `slice` copies forwards into a species result over its own buffer.
    check(
        "var u = new Uint8Array([1, 2, 3, 4]);
         u.constructor = { [Symbol.species]: function () { return new Uint8Array(u.buffer, 1); } };
         u.slice(0, 3); u.join()",
        "1,1,1,1",
    );
}

#[test]
fn promises_and_regexps_construct_through_species() {
    check(
        "class P extends Promise {}
         var made = [P.resolve(1).then(x => x), P.resolve(1).finally(() => 0),
                     P.resolve(1).catch(x => x)];
         String(made.every(p => p instanceof P))",
        "true",
    );
    check(
        "var seen = [];
         var p = Promise.resolve(1);
         p.constructor = { [Symbol.species]: class extends Promise {
             constructor(executor) { super(executor); seen.push('made'); } } };
         p.then(x => seen.push(x));
         var answer = () => seen.join(); 0",
        "made,1",
    );
    check(
        "var log = [];
         class R extends RegExp {
             exec(string) { log.push(this.flags + this.lastIndex); return super.exec(string); }
         }
         var parts = new R('-', 'g').exec && 'a-b'.split(new R('-'));
         [...'aa'.matchAll(new R('a', 'g'))];
         parts.join() + ' ' + log.slice(-6).join()",
        "a,b y0,y1,y2,g0,g1,g2",
    );
    // A species splitter need not be sticky, and keeps its `lastIndex`.
    check(
        "var splitter = /-/g;
         var r = /x/; r.constructor = { [Symbol.species]: function () { return splitter; } };
         r[Symbol.split]('a-b') + ' ' + splitter.lastIndex",
        ",b 0",
    );
}
