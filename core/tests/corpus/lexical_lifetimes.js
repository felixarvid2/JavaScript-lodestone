// A scope left by an exception, and entered again, gets new bindings.
var fs = [];
var run = f => { try { return f(); } catch (e) { return e.name; } };
var all = () => { var r = fs.map(run).join(); fs = []; return r; };
(function () {
  for (let i = 0; i < 3; i++) {
    try { let x = i; fs.push(() => x); if (i < 2) throw 0; } catch (e) {}
  }
})();
print(all());
(function () {
  for (let i = 0; i < 2; i++) {
    try { try { throw i; } catch (e) { fs.push(() => e); throw 1; } } catch (e) { fs.push(() => e); }
  }
})();
print(all());
(function () {
  for (let i = 0; i < 2; i++) {
    try { function g() { return i; } let h = () => g(); fs.push(h); throw 0; } catch (e) {}
  }
})();
print(all());
(function () {
  L: for (let i = 0; i < 3; i++) {
    try { let x = i; fs.push(() => x); if (i < 1) continue L; { let y = x + 10; fs.push(() => y); null.foo; } }
    finally { continue; }
  }
})();
print(all());
// A switch enters its scope after a declaration.
(function (v) {
  for (let i = 0; i < 2; i++)
    switch (v + i) { case 0: let q = 5; fs.push(() => q); break; case 1: fs.push(() => q, () => { q = 1; }); }
})(0);
print(all());
// Checks that stay: a read before, in a hoisted function, and on one path.
print(run(() => { let r = x; let x = 1; return r; }));
print(run(() => { { function r() { return x; } r(); let x = 1; } }));
print(run(() => { for (let i = 0; i < 2; i++) { if (i) y; else continue; let y = 1; } }));
print(run(() => { const a = () => b; const b = 2; return a() + b; }));
print(run(() => { let r = []; for (let i = 0; i < 2; i++) { r.push(() => (z = i, z)); if (i) r[0](); let z = 7; r.push(() => z); r[0](); } return r[1]() + r[3](); }));
print(run(() => { do { if (fs.length) { fs = []; return w; } let w = fs.push(1); } while (true); }));
print(run(() => { let s = 0; for (let i = 0, n = () => i; i < 3; i++) { s += i + n(); } return s; }));
print(run(() => { try { throw 0; } catch { return k; } finally { let k = 1; } let k = 2; }));
print(run(() => { let u = 1; try { return (() => u)(); } finally { u = 2; { let v = u; fs.push(() => v + u); } } }) + run(fs[0]));
print([...(function* () { for (let i = 0; i < 2; i++) { let m = i; yield () => m; m += 10; } })()].map(run).join());
print(run(() => { let r = () => c; if (r) c += 1; let c = 1; return r; }));
print(run(() => { for (let i = 0; ; i++) { if (i === 2) return typeof d; let d = i; fs.push(() => d); } }), all());
