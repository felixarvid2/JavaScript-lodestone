//! The bulk paths of the array, typed-array, collection and iteration
//! builtins, and the cases that must leave them: conversions and callbacks
//! that shrink or detach, getters, holes and species.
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
fn typed_array_searches() {
    check(
        "var u = new Uint8Array(1000), r = [];
         for (var at of [0, 127, 128, 129, 871, 872, 999]) {
           u.fill(0); u[at] = 5;
           r.push(u.indexOf(5) === at && u.lastIndexOf(5) === at
                  && u.indexOf(5, at + 1) === -1);
         }
         [r.every(x => x), u.indexOf(256), u.indexOf(5.5), u.indexOf('5'),
          u.indexOf(5, -1), u.includes(undefined)].join()",
        "true,-1,-1,-1,999,false",
    );
    check(
        "var f = new Float64Array([1, NaN, -0, 3]), g = new Float32Array([0.1]);
         var h = new Float16Array([0, -0, NaN]);
         [f.indexOf(NaN), f.includes(NaN), f.indexOf(0), f.lastIndexOf(0),
          g.indexOf(0.1), g.indexOf(Math.fround(0.1)),
          h.lastIndexOf(0), h.includes(NaN)].join()",
        "-1,true,2,2,-1,0,1,true",
    );
    check(
        "var b = new BigInt64Array([1n, -1n]);
         [b.indexOf(-1n), b.indexOf(2n ** 64n - 1n), b.indexOf(1n + 2n ** 64n),
          b.indexOf(1), b.includes(1n)].join()",
        "1,-1,-1,-1,true",
    );
    // The `fromIndex` conversion shrinks the array: the cut elements are
    // absent for `indexOf` and `undefined` for `includes`.
    check(
        "var r = new ArrayBuffer(8, { maxByteLength: 8 }), t = new Uint8Array(r);
         var shrink = at => ({ valueOf() { r.resize(2); return at; } });
         var a = [t.includes(undefined, shrink(0))];
         r.resize(8); a.push(t.includes(0, shrink(3)));
         r.resize(8); a.push(t.indexOf(0, shrink(3)));
         r.resize(8); a.push(t.lastIndexOf(0, shrink(7)));
         a.join()",
        "true,false,-1,1",
    );
}

#[test]
fn typed_array_bulk_writes() {
    check(
        "[new Uint8Array(4).fill(258, 1, 3),
          new Int16Array([3, -2, 1]).sort(),
          new Float32Array([3, NaN, -0, 0, -Infinity]).sort().map(x => 1 / x),
          new Float16Array([2, NaN, -1]).toSorted(),
          new BigInt64Array([2n, -3n]).sort(),
          new Uint16Array([1, 2, 3]).reverse(),
          new Int32Array([1, 2, 3]).toReversed(),
          new Int32Array([1, 2, 3]).with(-1, 9)].join(';')",
        "0,2,2,0;-2,1,3;0,-Infinity,Infinity,0.3333333432674408,NaN;-1,2,NaN;-3,2;3,2,1;3,2,1;1,2,9",
    );
    check(
        "var x = new Uint8Array([1, 2, 3, 4, 5]); x.set(x.subarray(0, 3), 2);
         var y = new Uint8Array(6); y.set(x, 1);
         [x, y, new Int8Array(new Uint8Array([200, 1])),
          new Float64Array(new Int16Array([-5])),
          new BigUint64Array(new BigInt64Array([-1n])),
          Uint8Array.from([1, 2, 300]), Int8Array.of(1, 200)].join(';')",
        "1,2,1,2,3;0,1,2,1,2,3;-56,1;-5;18446744073709551615;1,2,44;1,-56",
    );
    // A converting fill value and `with` value that resize the buffer.
    check(
        "var r = new ArrayBuffer(4, { maxByteLength: 8 }), t = new Uint8Array(r);
         t.set([1, 2, 3, 4]);
         var w = t.with(0, { valueOf() { r.resize(2); return 7; } });
         r.resize(4);
         t.fill({ valueOf() { r.resize(2); return 9; } });
         [w, t].join(';')",
        "7,2,0,0;9,9",
    );
}
