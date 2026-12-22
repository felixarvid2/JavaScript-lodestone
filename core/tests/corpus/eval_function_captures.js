// The functions that eval code declares see its own let, const and class.
var show = function (value) { print(String(value)); };
eval("let a = 1; const b = a + 1; class C { static v = 3 } function f() { return a + b + C.v; } show(f());");
show(f());
(0, eval)("let c = 4; function g() { return c++; } show(g());");
show(g());
(function () {
  eval("let d = 6; function h() { return d; } var early = function () { try { return h(); } catch (e) { return e.name; } };");
  show(h() + " " + early());
  eval("var seen; try { k(); } catch (e) { seen = e.name; } let l = 7; function k() { return l; } show(seen + ' ' + k());");
  eval("'use strict'; let m = 8; function n() { return m; } show(n());");
  eval("{ let o = 9; function p() { return o; } } show(p());");
  eval("let q = 10; function r() { return () => q++; } show(r()() + r()());");
})();
show(eval("function s() { return t; } let t = 11; s();"));
show(eval("let u = 12; function v(x = u) { return eval('x + u'); } v();"));
for (var i = 0; i < 2; i++) show(eval("let w = i; function x() { return w; } x"  )());
with ({ y: 1 }) { eval("let z = 13; function aa() { return z + y; } show(aa());"); }
// `this` and `new.target` are not references, wherever they are read.
show([(() => delete this)(), eval("delete this"), (function () { "use strict"; return (() => delete this)(); })()]);
show((function () { return [eval("delete new.target"), (() => delete new.target)(), eval("delete arguments")]; })());
