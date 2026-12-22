// A call through the `with` object of a direct `eval`'s caller takes it as
// `this`.
var log = print;
var o = { f(a) { return this === o ? 'this-o ' + a : 'other ' + a }, m: { g() { return 1 } } };
with (o) { log(eval('f(1)')); log(eval('f?.(2)')); log(eval('f`x`')); log(eval('(f)(3)')); log(eval('(() => f?.(4))()')); (function(){ log(eval('f?.(5)')) })() }
(function(){ eval('var h = function () { return this === undefined }'); log(h?.()); })()
with (o) { (function(){ log(f(1)) })(); (() => log(f(2)))(); log(f(3)); (function(){ log(eval('f(4)')) })() }
var g; with (o) { g = function () { return f(5) } } log(g());
