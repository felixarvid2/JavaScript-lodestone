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

#[test]
fn default_sort_order_of_primitives() {
    check(
        "[10, 1, -1, -10, 2, -2, 0, 100, 21, 2147483647, -2147483648, 3, undefined, 9]
             .sort().join()",
        "-1,-10,-2,-2147483648,0,1,10,100,2,21,2147483647,3,9,",
    );
    check(
        "var a = [1.5, -0, NaN, 1e21, -Infinity, 10, 2, 0, 1e-7].sort();
         a.map(x => Object.is(x, -0) ? '-0' : String(x)).join()",
        "-Infinity,-0,0,1.5,10,1e+21,1e-7,2,NaN",
    );
    check(
        "['b', 'aa', '\\u0100', 'a', '\\u00ff', '', '10', '9'].sort().join()",
        ",10,9,a,aa,b,\u{ff},\u{100}",
    );
    // Mixed kinds take the general path; `toSorted` reads holes.
    check(
        "[[10, '9', 1, true, null].sort().join('|'), [3, , 1].toSorted().join()].join(';')",
        "1|10|9||true;1,3,",
    );
}

#[test]
fn array_bulk_paths() {
    check(
        "[new Array(4).fill(7), [1, 2, 3, 4].fill(0, 1, -1), new Array(3).fill(1, 2),
          [1, , 3].with(0, 9), [1, , 3].toReversed(),
          [-5, 0, 2147483647, -2147483648, 1.5, -0, 'x', null, undefined, true, 2n].join()]
             .map(a => String(a)).join(';')",
        "7,7,7,7;1,0,0,4;,,1;9,,3;3,,1;-5,0,2147483647,-2147483648,1.5,0,x,,,true,2",
    );
    check(
        "[[1, , 3].with(0, 9).hasOwnProperty(1), [1, , 3].toReversed().hasOwnProperty(1)].join()",
        "true,true",
    );
    // A setter or a getter on the prototype chain sees every element.
    check(
        "var seen = [];
         Object.defineProperty(Array.prototype, 1, {
           configurable: true, get() { return 'p'; }, set(v) { seen.push(v); } });
         var a = [0, , 2];
         var w = a.with(0, 9), r = a.toReversed();
         new Array(3).fill(5);
         [w, r, seen, a.join()].join(';')",
        "9,p,2;2,p,0;5;0,p,2",
    );
    check(
        "var frozen = Object.freeze([1, 2]), e = [];
         try { frozen.fill(0); } catch (x) { e.push(x.name); }
         var proto = [], child = Object.create(proto);
         proto.length = 2; proto.fill('f');
         e.push(child[1], [, , 3].join(), Array.prototype.join.call(new Uint8Array([1, 2])));
         e.join(';')",
        "TypeError;f;,,3;1,2",
    );
}

#[test]
fn map_and_set_after_deleting_from_the_front() {
    // The first live entry is remembered; cursors, compaction, re-adding and
    // clearing keep it right.
    check(
        "var s = new Set(); for (var i = 0; i < 40; i++) s.add(i);
         var early = s.values(), out = [early.next().value];
         for (var i = 0; i < 30; i++) s.delete(s.values().next().value);
         out.push(early.next().value, [...s].join(' '));
         s.add(0); out.push([...s].slice(-2).join(' '));
         s.clear(); s.add('z'); out.push([...s].join());
         var m = new Map([[1, 2], [3, 4]]); m.delete(1); m.set(1, 5);
         out.push([...m].join(' '));
         out.join(';')",
        "0;30;30 31 32 33 34 35 36 37 38 39;39 0;z;3,4 1,5",
    );
    // `union` copies the receiver whole, or entry by entry past deletions,
    // and the copy is independent.
    check(
        "var a = new Set([1, 2, 3]), u = a.union(new Set([4]));
         u.delete(1); a.add(9);
         var b = new Set([1, 2, 3]); b.delete(2);
         var w = b.union(new Set([2]));
         [[...a], [...u], [...w], u.has(2), w.size].join(';')",
        "1,2,3,9;2,3,4;1,3,2;true;3",
    );
}

#[test]
fn subarray_pairs_and_typed_callbacks() {
    check(
        "var r = new ArrayBuffer(8, { maxByteLength: 8 }), t = new Uint8Array(r, 4), e = [];
         r.resize(2);
         try { t.subarray(0); } catch (x) { e.push(x.name); }
         r.resize(8); var s = new Uint8Array(r).subarray(2, 4);
         e.push(s.byteOffset, s.length, s.constructor === Uint8Array);
         var u = new Uint8Array(r).subarray(2); r.resize(6); e.push(u.length);
         e.join()",
        "RangeError,2,2,true,4",
    );
    check(
        "var p = ['k', 1]; Object.defineProperty(p, 1, { get: () => 2 });
         var q = [, 3];
         var proto = { 0: 'i', 1: 'j' };
         var o = Object.fromEntries([p, q, ['z', 4], proto]);
         [JSON.stringify(o), [...new Map([p, ['z', 4]])].join(' '),
          new Uint8Array([1, 2, 3]).map(x => x * 2), new Uint8Array([1, 2]).reduce((a, b) => a + b, 0)]
             .join(';')",
        r#"{"k":2,"undefined":3,"z":4,"i":"j"};k,2 z,4;2,4,6;3"#,
    );
}

/// Shortening an array by its `length`: at once when every index is an element, and one by one
/// where an index has attributes.
#[test]
fn array_length_writes() {
    check(
        "var a = [1, 2, 3, 4, 5], r = [];
         a.length -= 2; r.push(a.join(), 3 in a);
         a.length = 5; r.push(3 in a, a.length, Object.keys(a).join(''));
         a.named = 1; a.length = 0; r.push(a.length, Object.keys(a).join());
         a[4000000000] = 1; a[7] = 2; a.length = 8; r.push(a.length, 4000000000 in a, a[7]);
         a.length = 7; r.push(7 in a);
         r.join('|')",
        "1,2,3|false|false|5|012|0|named|8|false|2|false",
    );
    check(
        "'use strict';
         var a = [1, 2, 3, 4], r = [];
         Object.defineProperty(a, 1, { configurable: false });
         try { a.length = 0 } catch (e) { r.push(e.name) }
         r.push(a.length);
         var f = Object.freeze([1, 2]);
         try { f.length = 1 } catch (e) { r.push(e.name) }
         r.push(f.length);
         var o = Object.defineProperty([1, 2], 'length', { writable: false });
         try { o.length = 2 } catch (e) { r.push(e.name) }
         for (var bad of [-1, 1.5, 4294967296, NaN])
           try { [].length = bad } catch (e) { r.push(e.name) }
         var s = [1, 2, 3]; s.length = '1'; r.push(s.length);
         s.length = { valueOf: () => 0 }; r.push(s.length);
         class A extends Array {} ; var b = A.of(1, 2, 3); b.length = 1; r.push(b.join());
         var h = [1, 2, 3], e = h[Symbol.iterator](); e.next(); h.length = 1; r.push(e.next().done);
         r.join('|')",
        "TypeError|2|TypeError|2|TypeError|RangeError|RangeError|RangeError|RangeError|1|0|1|true",
    );
}

#[test]
fn typed_arrays_from_arrays_of_numbers() {
    check(
        "var a = [1, 257, -1, 2.7, NaN];
         [Uint8Array.from(a), new Uint8Array(a), Uint8ClampedArray.from(a),
          Int16Array.from(a), Float64Array.from(a), Float32Array.from([0.1, -0])]
           .map(t => t.constructor.name + ':' + t.join()).join(';')",
        "Uint8Array:1,1,255,2,0;Uint8Array:1,1,255,2,0;Uint8ClampedArray:1,255,0,3,0;\
         Int16Array:1,257,-1,2,0;Float64Array:1,257,-1,2.7,NaN;\
         Float32Array:0.10000000149011612,0",
    );
    // A hole reads from the prototype, and another value is converted only
    // after every element has been read.
    check(
        "var r = [];
         Array.prototype[1] = 7;
         r.push(Uint8Array.from([1, , 3]).join(), new Uint8Array([1, , 3]).join());
         delete Array.prototype[1];
         var a = [{ valueOf() { a[1] = 9; return 1; } }, 2];
         r.push(Uint8Array.from(a).join(), a.join() === '[object Object],9');
         var b = [1, 2], C = class extends Uint8Array {
           constructor(n) { super(n); b[0] = 9; }
         };
         r.push(C.from(b).join(), C.from(b).constructor === C);
         try { BigInt64Array.from([1]); } catch (e) { r.push(e.constructor.name); }
         r.push(Uint8Array.from([1, 2], x => x * 3).join());
         r.join(';')",
        "1,7,3;1,7,3;1,2;true;1,2;true;TypeError;3,6",
    );
    check(
        "var proto = Object.getPrototypeOf([].values()), next = proto.next, r = [];
         proto.next = function () { var s = next.call(this); if (!s.done) s.value++; return s; };
         r.push(Uint8Array.from([1, 2]).join(), new Uint8Array([1, 2]).join());
         proto.next = next;
         var a = [1, 2];
         a[Symbol.iterator] = function* () { yield 8; };
         r.push(Uint8Array.from(a).join(), new Uint8Array(a).join());
         r.join(';')",
        "2,3;2,3;8;8",
    );
}

#[test]
fn split_into_units_and_replace_one_occurrence() {
    check(
        "var s = 'ab\\u00e9\\u20ac\\ud83d\\ude00', p = s.split(''), r = [];
         r.push(p.length, p.join('|') === 'a|b|\\u00e9|\\u20ac|\\ud83d|\\ude00');
         r.push(s.split('', 2).join(), s.split('', 0).length, ''.split('').length);
         p.push('z'); r.push(p.length, 1 in p);
         r.join()",
        "6,true,a,b,0,0,7,true",
    );
    // A long result is joined from shared parts.
    check(
        "var s = 'x'.repeat(3000) + 'mid' + 'y\\u20ac'.repeat(1500), r = [];
         var a = s.replace('mid', '[$&]');
         r.push(a.length, a.slice(2998, 3007), a === s.slice(0, 3000) + '[mid]' + s.slice(3003));
         var b = s.replace('mid', (m, at, whole) => m + at + (whole === s));
         r.push(b.slice(3000, 3011), s.replace('', '>').slice(0, 3));
         r.push(s.replace('mid', '').length, s.replace('nothing', 'n') === s);
         r.push('abc'.replace('b', 'BB'), 'abc'.replace('abc', ''), 'aaa'.replace('a', 'b'));
         r.join()",
        "6005,xx[mid]y€,true,mid3000true,>xx,6000,true,aBBc,,baa",
    );
}

#[test]
fn comparator_sorts_are_stable_on_runs() {
    check(
        "var by = (a, b) => a.k - b.k, r = [], seed = 1;
         var random = n => (seed = seed * 48271 % 2147483647) % n;
         var shapes = [i => i, i => -i, i => i % 7, i => -(i % 9), i => random(5),
                       i => i < 100 ? i : 200 - i, i => i >> 3, i => -(i >> 3), i => random(1000)];
         for (var length of [0, 1, 2, 7, 8, 9, 17, 200]) {
           for (var shape of shapes) {
             var a = Array.from({length}, (_, i) => ({k: shape(i), at: i}));
             var s = a.toSorted(by);
             a.sort(by);
             var ok = s.every((x, i) => x === a[i]
               && (!i || a[i - 1].k < x.k || a[i - 1].k === x.k && a[i - 1].at < x.at));
             if (!ok || a.length !== length) r.push(length + ':' + shape);
           }
         }
         var calls = 0, up = Array.from({length: 100}, (_, i) => i);
         up.toSorted((a, b) => (calls++, b - a));
         r.push(calls);
         var mad = up.slice().sort(() => 1).sort(() => -1).sort(() => random(3) - 1);
         r.push(mad.toSorted((a, b) => a - b).join() === up.join());
         try { up.sort(() => { throw 1; }); } catch (e) { r.push(e, up[0], up[99]); }
         r.join()",
        "99,true,1,0,99",
    );
}

#[test]
fn spread_and_array_from_of_sets() {
    check(
        "var s = new Set([1, 'a', undefined, 4, 5]), r = [];
         s.delete(1); s.delete(4); s.add(1);
         r.push([...s].join(), Array.from(s).join(), [0, ...s, 9].join(), [...new Set].length);
         var a = Array.from(s); r.push(a.length, 2 in a, [, ...s].length);
         r.join(';')",
        "a,,5,1;a,,5,1;0,a,,5,1,9;0;4;true;5",
    );
    check(
        "var s = new Set([1, 2]), r = [];
         s[Symbol.iterator] = function* () { yield 8; };
         r.push([...s].join(), Array.from(s).join());
         var proto = Object.getPrototypeOf(new Set().values()), next = proto.next;
         proto.next = function () { var x = next.call(this); if (!x.done) x.value *= 10; return x; };
         s = new Set([1, 2]);
         r.push([...s].join(), Array.from(s).join());
         proto.next = next;
         class A extends Array {}
         var b = A.from(s);
         r.push(b.constructor === A, b.join(), Array.from(s, x => -x).join());
         var values = Set.prototype[Symbol.iterator];
         Set.prototype[Symbol.iterator] = function () { return [7].values(); };
         r.push([...s].join(), Array.from(s).join());
         Set.prototype[Symbol.iterator] = values;
         r.join(';')",
        "8;8;10,20;10,20;true;1,2;-1,-2;7;7",
    );
}

#[test]
fn normalization_of_latin_1_and_wider_text() {
    check(
        "var r = [], long = 'ab\\u00e9'.repeat(200);
         r.push('b\\u00e9'.localeCompare('b\\u00c9'), 'ab'.localeCompare('abc'),
                ''.localeCompare(''), long.localeCompare(long + ''));
         r.push('\\u00e9'.localeCompare('e\\u0301'), 'e\\u0301x'.localeCompare('\\u00e9x'),
                '\\u00ff'.localeCompare('\\u0100'));
         r.push(long.normalize() === long, long.normalize('NFD').length,
                long.normalize('NFD').normalize() === long);
         r.push('a\\u00a0b\\u00bd'.normalize('NFKC'), '\\u00a8'.normalize('NFKD').length);
         r.join()",
        "1,-1,0,0,0,0,-1,true,800,true,a b1\u{2044}2,2",
    );
}

#[test]
fn chained_iterator_helpers() {
    check(
        "var r = [];
         r.push([1, 2, 3, 4].values().map(x => x + 1).filter(x => x & 1).take(9).toArray().join());
         function* g() { var v = yield 1; yield 2; return 3; }
         r.push(g().map(x => x * 2).map(x => x + 1).toArray().join());
         var closed = 0, source = [5, 6].values().map(x => x);
         source.return = () => (closed++, {});
         try { source.map(() => { throw 'no'; }).map(x => x).toArray(); } catch (e) { r.push(e, closed); }
         var self = [1].values().map(() => chain.next()), chain = self.map(x => x);
         try { chain.next(); } catch (e) { r.push(e.constructor.name, chain.next().done); }
         var proto = Object.getPrototypeOf(self), next = proto.next;
         proto.next = function () { var s = next.call(this); if (!s.done) s.value += 100; return s; };
         r.push([1, 2].values().map(x => x).map(x => x).toArray().join());
         proto.next = next;
         r.join(';')",
        "3,5;3,5;no;1;TypeError;true;201,202",
    );
}

#[test]
fn typed_array_map_while_the_callback_changes_things() {
    check(
        "var r = [], buffer = new ArrayBuffer(4, { maxByteLength: 8 });
         var t = new Uint8Array(buffer); t.set([1, 2, 3, 4]);
         r.push(t.map((x, i) => { if (i === 0) buffer.resize(2); return x === undefined ? 9 : x * 200; }).join());
         r.push(new Uint8Array([1, 2]).map(x => ({ valueOf: () => x + 0.5 })).join());
         r.push(new Uint8ClampedArray([1, 2]).map(x => x * 200.5).join());
         var whole = new Uint8Array(8), target;
         whole.constructor = { [Symbol.species]: function (n) { return target = new Float32Array(n); } };
         r.push(whole.map((x, i) => { if (i === 1) target.buffer.transfer(); return i + 1; }).length);
         r.push(new BigInt64Array([1n, 2n]).map(x => -x).join());
         try { new Uint8Array(1).map(() => 1n); } catch (e) { r.push(e.constructor.name); }
         r.join(';')",
        "200,144,9,9;1,2;200,255;0;-1,-2;TypeError",
    );
}

#[test]
fn freeze_and_seal_reflag_a_plain_object_at_once() {
    check(
        "var flags = o => Reflect.ownKeys(o).map(k => {
           var d = Object.getOwnPropertyDescriptor(o, k);
           return String(k) + ':' + ('value' in d ? +d.writable : 'a') + +d.enumerable + +d.configurable;
         }).join(' ');
         var y = Symbol('y'), make = () => {
           var o = { a: 1, 2: 'two', get g() { return 3; }, [y]: 4 };
           Object.defineProperty(o, 'h', { value: 5, writable: true });
           return o;
         };
         var f = Object.freeze(make()), s = Object.seal(make()), r = [flags(f), flags(s)];
         r.push(Object.isFrozen(f), Object.isSealed(s), Object.isFrozen(s), f.g);
         f.a = 9; s.a = 9; r.push(f.a, s.a, delete s.a);
         var proto = { p: 1 }, child = Object.create(proto), read = () => (child.p = 2, child.p);
         var warm = Object.create(proto); warm.p = 3; Object.freeze(proto);
         r.push(read(), warm.p, Object.keys(child).length);
         r.join(';')",
        "2:010 a:010 g:a10 h:000 Symbol(y):010;2:110 a:110 g:a10 h:100 Symbol(y):110;\
         true;true;false;3;1;9;false;1;3;0",
    );
}

#[test]
fn json_quotes_runs_and_escapes() {
    check(
        r#"var s = 'a"b\\c\b\t\n\f\r\u0000\u001f\u007f\u00e9 end', r = [];
         r.push(JSON.stringify(s), JSON.stringify(s) === JSON.stringify([s]).slice(1, -1));
         r.push(JSON.stringify('\ud83d\ude00\ud800x\udc00\u20ac"'));
         r.push(JSON.stringify(['x\ud83d\ude00\ud800']), JSON.stringify(''));
         var long = 'ab\n'.repeat(200), q = JSON.stringify(long);
         r.push(q.length, JSON.parse(q) === long);
         String.prototype.toJSON = () => 'no';
         r.push(JSON.stringify('s'), JSON.stringify('s', (k, v) => v + '!'),
                JSON.stringify('s', ['a'], 2), JSON.stringify(new String('w')));
         delete String.prototype.toJSON;
         r.join(' ')"#,
        "\"a\\\"b\\\\c\\b\\t\\n\\f\\r\\u0000\\u001f\u{7f}\u{e9} end\" true \
         \"\u{1f600}\\ud800x\\udc00\u{20ac}\\\"\" [\"x\u{1f600}\\ud800\"] \"\" 802 true \
         \"s\" \"s!\" \"s\" \"no\"",
    );
}

#[test]
fn match_all_steps_like_its_next() {
    check(
        "var r = [], it = 'aXbX'.matchAll(/X*/g);
         r.push([...it].map(m => m.index + ':' + m[0]).join(), [...it].length);
         r.push(Array.from('ab'.matchAll(/./g), m => m[0]).join());
         var proto = Object.getPrototypeOf(it), next = proto.next;
         proto.next = function () { var s = next.call(this); if (!s.done) s.value = 'seen'; return s; };
         r.push([...'aa'.matchAll(/a/g)].join());
         proto.next = next;
         var exec = RegExp.prototype.exec, calls = 0;
         RegExp.prototype.exec = function (s) { calls++; return exec.call(this, s); };
         r.push([...'aa'.matchAll(/a/g)].join(), calls);
         RegExp.prototype.exec = exec;
         r.join(';')",
        "0:,1:X,2:,3:X,4:;0;a,b;seen,seen;a,a;3",
    );
}

#[test]
fn group_by_makes_dense_arrays() {
    check(
        "var g = Object.groupBy([1, 2, 3, undefined], x => x % 2),
             m = Map.groupBy('abca', c => c);
         var d = Object.getOwnPropertyDescriptor(g[1], 0);
         [Object.keys(g).join(), g[1].join(), g[0].join(), g.NaN.length, 0 in g.NaN,
          d.writable && d.enumerable && d.configurable, m.get('a').join(), m.size].join(';')",
        "0,1,NaN;1,3;2;1;true;true;a,a;3",
    );
}

/// What every array method that has a direct path makes of a hole at index 1.
const HOLES: &str = "function holes(make) {
       var out = [];
       var add = (name, f) => { var a = make([5, , 7]); var r = f(a);
         out.push(name + ':' + (Array.isArray(r) ? '[' + Array.from(r, String) + ']' : String(r))
                  + (Object.hasOwn(a, 1) ? '!' : '')); };
       add('indexOf', a => a.indexOf(9)); add('lastIndexOf', a => a.lastIndexOf(9));
       add('includes', a => a.includes(9)); add('slice', a => a.slice(0, 2));
       add('concat', a => a.concat([1])); add('splice', a => a.splice(1, 1));
       add('shift', a => (a.shift(), a[0])); add('unshift', a => (a.unshift(1), a[2]));
       add('join', a => a.join('-')); add('reverse', a => (a.reverse(), a[1]));
       add('push', a => a.push(1)); add('fill', a => a.fill(3)[1]);
       add('store', a => { a[1] = 4; return a[1]; });
       add('append', a => { a[3] = 4; return a.length; });
       return out.join(' ');
     }
     var same = (a) => a, on = proto => a => Object.setPrototypeOf(a, proto);
     var own = o => Object.assign(Object.create(Array.prototype), o);";

#[test]
fn prototypes_with_indices_matter_to_their_own_objects_only() {
    let check = |source: &str, expected: &str| check(&format!("{HOLES} {source}"), expected);
    // Prototypes with indices, but of something else.
    check(
        "var f = function() {}; f[1] = 9;
             for (var p of [Object('abc'), new Uint8Array(3), [1, 2], new Proxy([], {}), f,
                            (function() { return arguments; })(1, 2)]) Object.create(p);
             holes(same)",
        "indexOf:-1 lastIndexOf:-1 includes:false slice:[5,undefined] \
         concat:[5,undefined,7,1] splice:[undefined]! shift:undefined! unshift:undefined! \
         join:5--7 reverse:undefined push:4 fill:3! store:4! append:4",
    );
    // The array's own, and one two steps up.
    check(
        "holes(on(own({1: 9})))",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    check(
        "holes(on(Object.create(own({1: 9}))))",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    // A function, a frozen object and a proxy with one.
    check(
        "var f = function() {}; f[1] = 9; Object.setPrototypeOf(f, Array.prototype); holes(on(f))",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    check(
        "var a = on(Object.freeze(own({1: 9})))([5, , 7]); a[1] = 4; [a[1], a.indexOf(9)].join()",
        "9,1",
    );
    check(
        "holes(on(new Proxy(own({1: 9}), {})))",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    // Those of every array.
    check(
        "Object.create([1]); Array.prototype[1] = 9; var r = holes(same);
             delete Array.prototype[1]; r",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    check(
        "Object.create([1]); Object.prototype[1] = 9; var r = holes(same);
             delete Object.prototype[1]; r",
        "indexOf:1 lastIndexOf:1 includes:true slice:[5,9] concat:[5,9,7,1] splice:[9]! \
         shift:9! unshift:9! join:5-9-7 reverse:9 push:4 fill:3! store:4! append:4",
    );
    // One that comes later.
    check(
        "Object.create([1]); var p = own({}); var a = on(p)([5, , 7]); var r = [a.indexOf(9)];
             p[1] = 9; r.push(a.indexOf(9)); r.join()",
        "-1,1",
    );
}

/// The keys and values of an object listed at once, where that shows no difference to one at a
/// time. What Node answers is expected.
#[test]
fn own_properties_listed_at_once() {
    let list = "var s = Symbol(), J = JSON.stringify;
        var L = o => Reflect.ownKeys(o).map(k => typeof k == 'symbol' ? '@' : k).join();
        var all = o => { var {a, 1: one, [s]: sy, ...r} = o;
            return [L({...o}), L(r), Object.keys(o), J(Object.values(o)), J(Object.entries(o)),
                    typeof sy, one].join(' ') };";
    let check = |source: &str, expected: &str| check(&format!("{list} {source}"), expected);
    for (source, expected) in [
        (
            "({b: 1, [s]: 2, a: 3, [Symbol.iterator]: 4})",
            r#"b,a,@,@ b,@ b,a [1,3] [["b",1],["a",3]] number "#,
        ),
        (
            "Object.assign([1, , 3], {n: 1, [s]: 2})",
            r#"0,2,n,@ 0,2,n 0,2,n [1,3,1] [["0",1],["2",3],["n",1]] number "#,
        ),
        (
            "(() => { var a = [1, 2, 3]; a.length = 1; return a })()",
            r#"0 0 0 [1] [["0",1]] undefined "#,
        ),
        (
            "({2: 'c', x: 1, 1: 'b', [s]: 1})",
            r#"1,2,x,@ 2,x 1,2,x ["b","c",1] [["1","b"],["2","c"],["x",1]] number b"#,
        ),
        (
            "({a: 1, get b() { return this.a + 1 }, c: 3})",
            r#"a,b,c b,c a,b,c [1,2,3] [["a",1],["b",2],["c",3]] undefined "#,
        ),
        (
            "Object.defineProperty({a: 1, b: 2}, 'a', {enumerable: false})",
            r#"b b b [2] [["b",2]] undefined "#,
        ),
        (
            "Object.freeze([1, 2])",
            r#"0,1 0 0,1 [1,2] [["0",1],["1",2]] undefined 2"#,
        ),
    ] {
        check(&format!("all({source})"), expected);
    }
    check(
        "var big = {[s]: 1}; for (var i = 0; i < 100; i++) big['k' + i] = i; delete big.k3;
         Object.defineProperty(big, 'h', {value: 1}); big.late = 2;
         [L({...big}).slice(-13), Object.keys(big).length, J(Object.entries(big)).slice(-22)].join(' ')",
        r#"98,k99,late,@ 100 ["k99",99],["late",2]]"#,
    );
    check(
        "class Q { constructor(o) { Object.assign(this, o) } }
         class R extends Q { x = 1; #p = 2; y = {...this} }
         J(new R({m: 1})) + L({...new R({m: 1})})",
        r#"{"m":1,"x":1,"y":{"m":1,"x":1}}m,x,y"#,
    );
}

/// `toJSON` and getters change what is being written.
#[test]
fn json_text_of_an_object_that_changes() {
    for (source, expected) in [
        (
            "var o = {a: 1, b: {toJSON() { o.c = 5; delete o.a; o.a = 9; return 7 }}, c: 3, d: 4};
             JSON.stringify(o) + JSON.stringify(o)",
            r#"{"a":1,"b":7,"c":5,"d":4}{"b":7,"c":5,"d":4,"a":9}"#,
        ),
        (
            "var o = {a: {toJSON() { o.b = 'x'; o.z = 1; return 1 }}, b: 2,
                      get c() { return this.b + '!' }}; JSON.stringify(o)",
            r#"{"a":1,"b":"x","c":"x!"}"#,
        ),
        (
            "var o = {a: {toJSON() { delete o.b; return 1 }}, b: 2, c: 3}; JSON.stringify(o)",
            r#"{"a":1,"c":3}"#,
        ),
        (
            "var a = [1, , undefined, () => 1, Symbol(), -0, -12, 1e21, NaN, 2147483648,
                      -2147483648, {toJSON() { a.length = 13; return 0 }}, 5, 6, 7];
             JSON.stringify(a)",
            "[1,null,null,null,null,0,-12,1e+21,null,2147483648,-2147483648,0,5,null,null]",
        ),
        (
            "var a = [{toJSON() { a.shift(); return 'x' }}, 1, 2, 3]; JSON.stringify(a)",
            r#"["x",2,3,null]"#,
        ),
        (
            "Array.prototype[0] = 'proto'; var r = JSON.stringify([, 1]);
             delete Array.prototype[0]; r",
            r#"["proto",1]"#,
        ),
        (
            "var o = {}, q = o; for (var i = 0; i < 40; i++) q = q.n = {}; q.top = o; var r;
             try { JSON.stringify(o) } catch (e) { r = e.name } q.top = 1;
             var x = {v: 1}, d = x; for (i = 0; i < 30; i++) d = [d, x];
             [r, JSON.stringify(o).length, JSON.stringify(d).length].join()",
            "TypeError,249,307",
        ),
    ] {
        check(source, expected);
    }
}
