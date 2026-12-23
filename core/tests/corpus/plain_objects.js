// Object literals that start with plain fields, and the copies and listings
// of objects whose properties are all plain. Every case runs often enough to
// meet the shape its literal cached the first time.
var log = [];
function show(o) {
    var out = [];
    for (var key of Reflect.ownKeys(o)) {
        var d = Object.getOwnPropertyDescriptor(o, key);
        out.push(String(key) + (d.get || d.set ? '~' : '=' + String(d.value)) +
            (d.writable === false ? '!w' : '') + (d.enumerable ? '' : '!e') + (d.configurable ? '' : '!c'));
    }
    return out.join(' ');
}
function thrice(make) {
    var last;
    for (var i = 0; i < 3; i++) { var now = show(make(i)); if (last !== undefined && i === 2 && now !== last) print('differs', now); last = now; }
    print(last);
}
var t = true, n = null, base = { p: 1, q: 2 };

// Values that branch, call and nest.
thrice(() => ({ a: t ? 1 : 2, b: n || 3, c: n?.x, d: t && { e: t ? { f: 1, g: 2 } : 0 }.e.g, h: 5 }));
thrice(() => ({ a: 1, b: (() => { try { return t ? 7 : 8; } finally { log.push(1); } })(), c: [t ? 1 : 2, ...[3, 4]].length }));
thrice(() => t ? { a: 1, b: 2 } : { c: 3, d: 4 });
thrice(() => [{ a: 1, b: 2 }, { a: t ? 3 : 4, b: 5 }][t ? 1 : 0]);
// A prefix, then what ends it.
thrice(() => ({ a: 1, b: 2, ...base, c: 3 }));
thrice(() => ({ a: 1, b: 2, p: 0, ...base, a: 9 }));
thrice(() => ({ a: 1, b: 2, m() { return super.toString; }, c: 3 }));
thrice(() => ({ a: 1, b: 2, get g() { return 1; }, a: 3, c: 4 }));
thrice(() => ({ a: 1, b: 2, a: 3, c: 4 }));
thrice(() => ({ a: 1, b: 2, 0: 'zero', c: 4, 1: 'one' }));
thrice(() => ({ a: 1, b: 2, ['c' + 1]: 3, d: 4 }));
thrice(() => ({ a: 1, b: 2, __proto__: { z: 1 }, c: 3 }));
print(Object.getPrototypeOf({ a: 1, b: 2, __proto__: base, c: 3 }) === base);
// More fields than go to slots at once, and more than a shape holds.
var many = ['return {'];
for (var i = 0; i < 70; i++) many.push('k' + i + ': ' + (i % 7 ? i : 't ? ' + i + ' : 0') + ',');
many.push('}');
var wide = Function('t', many.join(''));
for (var i = 0; i < 3; i++) { var w = wide(true); print(Object.keys(w).length, w.k0, w.k47, w.k48, w.k49, w.k69); }
// A generator stops inside a literal.
function* stops() { return { a: yield 1, b: t ? yield 2 : 0, c: 3 }; }
for (var i = 0; i < 3; i++) { var g = stops(); g.next(); g.next('x' + i); print(show(g.next('y').value)); }
// A value that throws, and one that makes the same literal.
function again(depth) { return { depth: depth, inner: depth ? again(depth - 1) : null, last: 1 }; }
print(JSON.stringify(again(3)));
function fails(f) { return { a: 1, b: f(), c: 2 }; }
for (var i = 0; i < 3; i++) { try { fails(() => { throw i; }); } catch (e) { print('threw', e); } print(show(fails(() => 1))); }

// Spread.
thrice(() => ({ ...base }));
thrice(() => ({ ...base, ...{ q: 3, r: 4 } }));
thrice(() => ({ ...{} , x: 1 }));
thrice(() => ({ ...null, ...undefined, ...1, ...'hi', ...[7, 8] }));
thrice(() => ({ ...{ b: 1, 2: 'two', a: 2, 1: 'one' } }));
thrice(() => ({ ...{ b: 1, [Symbol.iterator]: 2, a: 3 } }));
thrice(() => ({ ...{ get g() { log.push('g'); return 5; }, h: 6 } }));
thrice(() => ({ get q() { return 0; }, ...base }));
thrice(() => { var o = { a: 1, b: 2, c: 3 }; delete o.b; return { ...o, d: 4 }; });
thrice(() => { var o = { a: 1, b: 2 }; Object.defineProperty(o, 'a', { enumerable: false }); return { ...o }; });
thrice(() => { var o = Object.freeze({ a: 1, b: 2 }); return { ...o }; });
thrice(() => { var o = Object.create({ up: 1 }); o.own = 2; return { ...o }; });
thrice(() => ({ ...wide(true), z: 1 }));
var copy = { ...base }; copy.p = 10; copy.s = 1; delete copy.q; print(show(base), '|', show(copy));
// Rest.
thrice(() => { var { a, ...r } = { a: 1, b: 2, c: 3 }; return r; });
thrice(() => { var { a, b, ...r } = { b: 2, d: 5, a: 1 }; return r; });
thrice(() => { var { ...r } = base; return r; });

// Object.assign.
thrice(() => Object.assign({}, base));
thrice(() => Object.assign({ q: 0, z: 1 }, base, null, { z: 2 }));
thrice(() => { var o = { a: 1 }; return Object.assign(o, o); });
thrice(() => Object.assign([1], { a: 1, length: 3 }));
var seen = [];
var setter = { set q(v) { seen.push(v); }, get r() { return 1; } };
thrice(() => Object.assign(Object.create(setter), base));
thrice(() => Object.assign({ set q(v) { seen.push('own' + v); } }, base));
print(seen.join());
var kills = { a: 1, b: 2, c: 3 };
print(show(Object.assign(Object.create({ set a(v) { delete kills.b; kills.d = 4; } }), kills)));
for (var target of [Object.freeze({}), Object.freeze({ q: 1 }), Object.create({}, { q: { value: 1 } }), Object.create(Object.freeze({ q: 1 }))]) {
    try { print(show(Object.assign(target, base))); } catch (e) { print(e.constructor.name, show(target)); }
}
print(show(Object.assign({}, { __proto__: null, x: 1 }, JSON.parse('{"__proto__": 3, "y": 2}'))));
print(show(Object.assign(new Proxy({}, { set(o, k, v) { log.push(k); o[k] = v; return true; } , defineProperty(o, k, d) { return Reflect.defineProperty(o, k, d); } }), base)));

// Listings.
for (var o of [base, {}, { b: 1, 2: 'two', a: 2, 1: 'one' }, [1, , 3], 'str', { get g() { return 4; }, h: 5 }, wide(true).k0, function f() { }, Object.create({ up: 1 })])
    print(JSON.stringify([Object.keys(o), Object.values(o), Object.entries(o)]));
var listed = Object.keys(base); listed.push('more'); print(listed.length, Object.keys(base).length, Object.entries(base)[1].concat(3).join());

// for-in.
function names(o, during) { var out = []; for (var k in o) { out.push(k); if (during) during(o, k); } return out.join(); }
function Parent() { this.own = 1; } Parent.prototype.up = 2;
for (var i = 0; i < 2; i++) {
    print(names({ a: 1, b: 2 }), names({}), names(new Parent), names(Object.create(new Parent, { own: { value: 1 } })));
    print(names({ a: 1, b: 2, c: 3 }, (o, k) => { delete o.b; o.d = 4; }));
    print(names([5, 6]), names('ab'), names(null), names(Object.assign([1], { x: 1 })), names(function () { }));
    print(names(Object.create({ 3: 1, z: 1 }, { a: { value: 1, enumerable: true }, z: { value: 2 } })));
    print(names({ a: 1, [Symbol.iterator]: 2 }), names(Object.create({ [Symbol.iterator]: 2 })), names((function () { return arguments; })(1, 2)));
}
Object.prototype.late = 1; Array.prototype.extra = 2;
print(names({ a: 1 }), names([1]), names({ late: 0 }));
delete Object.prototype.late; delete Array.prototype.extra;
print(names({ a: 1 }), names([1]), names(new (class { x = 1; m() { } })));

// Closures.
var made = [];
for (let i = 0; i < 3; i++) made.push(() => i, function f() { return i; }, async () => i, function* () { yield i; });
print(made.map((f) => typeof f + f.length + f.name + ('prototype' in f)).join(), made[4](), made[9](), new made[1]() instanceof made[1], made[11]().next().value);
try { new made[0]; } catch (e) { print(e.constructor.name); }
