// An array pattern's hole steps the iterator without reading `value`.
var log = print;
function it(n) { var i = 0; return { [Symbol.iterator]() { return this }, next() { log('next ' + i); var k = i++; return { get done() { log('done ' + k); return k >= n }, get value() { log('value ' + k); return k } } }, return() { log('return'); return {} } } }
var a, b;
[, a] = it(3); log(a);
[, , a] = it(1); log(a);
var [, c, , d = 9] = it(3); log(c + ' ' + d);
(function ([, { toString: t } = {}]) { log(typeof t) })(it(5));
[a, , ...b] = it(4); log(a + ' ' + b);
var arr = [1, 2, 3]; Object.defineProperty(arr, 0, { get() { log('element 0'); return 0 } });
var [, e] = arr; log(e);
try { var [,] = { [Symbol.iterator]() { return { next() { return 1 } } } } } catch (x) { log(x.name) }
function* g() { try { log('a'); yield 1; log('b'); yield 2 } finally { log('fin') } }
var [,] = g(); [, , ,] = g(); var [, f] = 'xy'; log(f);
var [, h] = new Set([7, 8]); log(h);
