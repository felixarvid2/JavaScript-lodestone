// `return()` into `yield*` returns the delegate's finished value as it is, in
// as many jobs as that takes: no second await of it.
var p = print, out = [];
function it(n, o) { var i = 0; return { [Symbol.iterator]() { return this; }, next(v) { out.push('next ' + v); return {done: i++ >= n, value: i}; }, return(v) { out.push('ret ' + v); return {done: true, value: 'R'}; } }; }
async function* g() { out.push('got ' + (yield* it(3))); }
var x = g(); var t = 0; function L(n) { return [v => out.push(n + ' ' + JSON.stringify(v)), e => out.push(n + '! ' + e)]; }
x.next(1).then(...L('a')); x.return('v').then(...L('b')); x.next(2).then(...L('c'));
(function f() { if (++t < 14) Promise.resolve().then(() => { out.push('-' + t); f(); }); else { p(out.join(' ')); third(); } })();
function third() { out = []; t = 0;
  var x = g2(); async function* g2() { yield* [1, 2, 3]; }
  x.next().then(...L('a')); x.return(5).then(...L('b'));
  (function f() { if (++t < 14) Promise.resolve().then(() => { out.push('-' + t); f(); }); else p(out.join(' ')); })(); }
