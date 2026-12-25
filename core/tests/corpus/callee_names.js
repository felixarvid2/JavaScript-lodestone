// The message of the TypeError for a value that is not callable names it.
function message(f) {
    try {
        f();
    } catch (e) {
        return e instanceof TypeError ? e.message : String(e);
    }
    return "no error";
}
var a = { b: { c: { d: { e: 1 } } }, n: null, f: function () { return this; } };
var g = 5;
var list = [1, 2, 3];
print(message(function () { g(); }));
print(message(function () { return g(1, 2); }));
print(message(function () { a.b(); }));
print(message(function () { return a.b.c(1, a.n); }));
print(message(function () { a.b.c.d.e(); }));
print(message(function () { a.missing(function () { return a.other; }); }));
print(message(function () { a.f().b(); }));
print(message(function () { a[g](); }));
print(message(function () { a.b(...list); }));
print(message(function () { g(...list); }));
print(message(function () { var v = 1; v(); }));
print(message(function () { var v = a; v.b(); }));
print(message(function () { (g ? a.b : a.n)(); }));
print(message(function () { (a.zero || a.n)(); }));
print(message(function () { (0, a.b)(); }));
print(message(function () { a.b(g ? 1 : 2, g || 3); }));
print(message(function () { this.x(); }.bind({ x: 1 })));
print(message(function () { (function () { return 1; })()(); }));
print(message(function () { list.map(1); }));
print(message(function () { for (var i = 0; i < 2; i++) a.b(i); }));
print(message(function () { a?.b(); }));
print(message(function () { a.f = a.f; a.b.c = a.b.c; a.b.c(); }));
