// Calls through a `with` object take it as `this`: in an optional call and in
// direct `eval` code too.
var log = print;
var o = { f(a) { return this === o ? 'this-o ' + a : 'other ' + a }, n: null, k: { m() { return this === o.k } } };
function g(x) { return this === undefined || this === globalThis ? 'global ' + x : 'bad' }
var u;
with (o) { log(f?.(1)); log(n?.(2)); log(u?.(3)); log(g?.(4)); log(f?.(...[5])); log(n?.(...[1])); log(k?.m?.()); log(k.m?.()); log(n?.(f?.(1))) ; log(f?.(1)?.toUpperCase?.()) }
(function () { var local = function (y) { return 'local ' + y }; with (o) { log(local?.(6)); log((() => f?.(7))()) } })();
with (o) { try { missing?.(1) } catch (e) { log(e.name) } log(eval('f?.(8)')) }
