// Builtins with a path for the common case: promises nobody else holds the
// functions of, bound functions, spread of whole arrays, one-unit strings
// and JSON text.
var log = [];
// Order of reactions and what settles the promise a `then` returns.
var p = Promise.resolve(1);
p.then((v) => { log.push('a' + v); return 2; }).then((v) => { log.push('b' + v); throw 3; }).catch((v) => { log.push('c' + v); return { then(f) { log.push('t'); f(4); f(5); } }; }).then((v) => log.push('d' + v));
p.then((v) => { log.push('A' + v); return Promise.resolve(6); }).then((v) => log.push('B' + v));
p.then().then((v) => log.push('pass' + v));
Promise.reject(7).then((v) => log.push('no')).then(null, (v) => log.push('skip' + v));
var self = p.then(() => self); self.catch((e) => log.push(e instanceof TypeError ? 'self' : e));
p.then(() => ({ get then() { throw 'getter'; } })).catch((e) => log.push(e));
Promise.reject(8).finally(() => log.push('f')).catch((e) => log.push('g' + e));
print(Promise.resolve(p) === p, Promise.resolve(1) === p);
class Sub extends Promise { constructor(f) { super(f); Sub.made = (Sub.made || 0) + 1; } }
var sub = Sub.resolve(1).then((v) => v + 1); print(sub instanceof Sub, Sub.made);
sub.then((v) => log.push('sub' + v));
class Other extends Promise { static get [Symbol.species]() { return Promise; } }
print(Other.resolve(1).then() instanceof Other, Other.reject(1).catch(() => { }).constructor === Promise);
var names = []; new Promise((f, r) => { names.push(f.name, f.length, r.name, r.length, Object.keys(f).length, f === r, 'prototype' in f); f.extra = 1; print(Object.getOwnPropertyNames(f).join()); });
print(names.join('|'));
(async () => { try { await Promise.reject(9); } catch (e) { log.push('await' + e); } return 10; })().then((v) => log.push('async' + v));
Promise.all([1, p, Promise.resolve(2)]).then((v) => log.push('all' + v.join('')));
Promise.any([Promise.reject(1), 5]).then((v) => log.push('any' + v));
(function later(n) { n ? Promise.resolve().then(() => later(n - 1)) : print(log.join()); })(50);

// Bound functions.
function target(a, b, c) { return [this && this.t, a, b, c].join(); }
var bound = target.bind({ t: 1 }, 2);
print(bound(3, 4), bound.length, bound.name, Object.getOwnPropertyNames(bound).join(), 'prototype' in bound);
print(target.bind().length, target.bind(0, 1, 2, 3, 4).length, bound.bind(0, 1).name, bound.bind(0, 1).length);
print((() => 1).bind().name + '|', (function () { }).bind().name + '|', (class K { constructor(a) { } }).bind().name, (class { static name = 5 }).bind().name + '|');
Object.defineProperty(target, 'name', { value: 7 }); Object.defineProperty(target, 'length', { value: 9.7 });
print(target.bind(0, 1).name + '|', target.bind(0, 1).length);
var renamed = function () { }; Object.defineProperty(renamed, 'name', { value: 'a name that is long enough to be shared' });
print(renamed.bind().name, renamed.bind().bind().name);
print(target.prototype.constructor === target, Object.getOwnPropertyDescriptor(bound, 'name').writable);

// Spread.
var a = [1, 2, 3];
print([...a].join(), [0, ...a, 4, ...a].length, [...[]].length, [...a, ...[]].length, [...'ab', ...a].join());
var holed = [1, , 3]; print(1 in [...holed], [...holed].length);
var copied = [...a]; copied.push(4); a[0] = 9; print(copied.join(), a.join());
Array.prototype[Symbol.iterator] = (function (values) { return function () { log.push('iter'); return values.call(this); }; })(Array.prototype[Symbol.iterator]);
print([...a].join());
Array.prototype[Symbol.iterator] = Array.prototype.values;
print([...a].join(), Math.max(...a), String.fromCharCode(...[72, 105]));
var big = []; for (var i = 0; i < 1000; i++) big[i] = i; print([...big, ...big].length, [...big, ...big][1999]);

// One-unit strings.
var s = 'h\u00e9llo \u4f60\ud83d\ude00';
var units = []; for (var i = 0; i < s.length + 1; i++) units.push(s[i] === s.charAt(i) || s[i], typeof s[i]);
print(units.join(), s[-1], s['1'], s[1.5], s['length'], s[4294967295]);
print('a,b,,c'.split(',').join('|'), 'abc'.split('').join('|'), 'a'.split('b').length, s.slice(1, 2) === s[1], 'xyz'.substring(1, 2) === 'y');
print(JSON.stringify('a\u4f60 b'.split(' ')), 'aXbXc'.split('X', 2).join());
var keyed = {}; for (var c of 'banana') keyed[c] = (keyed[c] || 0) + 1; print(JSON.stringify(keyed));

// JSON.
var shared = { n: null, t: true, f: false, i: 7, m: -7, d: 1.5, e: 1e21, x: NaN, u: undefined, s: 'plain', q: 'qu"o\\te', c: '\n\u0001\u007f\u00ff', w: '\u4f60\ud800', fn() { }, y: Symbol() };
print(JSON.stringify(shared)); print(JSON.stringify([shared.u, shared.fn, shared.y, -0, 0, 9, 10]));
print(JSON.stringify(shared, ['i', 's', 'i', 1], 2)); print(JSON.stringify({ a: [1, { b: [] }], c: {} }, null, '--'));
print(JSON.stringify({ a: 1, b: { c: 2 } }, function (k, v) { log.push(k + ':' + (this[k] === v)); return k === 'c' ? undefined : v; }));
print(JSON.stringify({ toJSON(k) { return 'key ' + k; } }), JSON.stringify({ in: { toJSON(k) { return 'key ' + k; } } }), JSON.stringify([{ toJSON(k) { return typeof k + k; } }]));
print(JSON.stringify(undefined), JSON.stringify(() => 1), JSON.stringify(Object(1)), JSON.stringify(Object('s')), JSON.stringify(new Date(0)));
print(JSON.stringify({ b: 1, 2: 1, a: 1, 1: 1 }), JSON.stringify(Object.create({ up: 1 }, { hid: { value: 1 }, own: { value: 2, enumerable: true } })));
var loop = { a: 1 }; loop.loop = loop; try { JSON.stringify(loop); } catch (e) { print(e.constructor.name); }
var gone = { get a() { delete this.b; return 1; }, b: 2, c: 3 }; print(JSON.stringify(gone));
var text = 'x'.repeat(300) + '"'; print(JSON.stringify(text).length, JSON.stringify({ [text]: text }).length);
