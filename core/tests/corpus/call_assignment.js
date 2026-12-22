// Sloppy code may name a call as an assignment target (web compatibility):
// the call runs, then a ReferenceError; the right side does not run.
var calls = 0;
function f() { calls++; return 1; }
function run(body) {
  try { Function('f', body)(f); print('ran', calls); } catch (e) { print(e.name, calls); }
}
run('f() = f()');
run('f() += f()');
run('f()++');
run('var x = [--f(), 2]');
run('for (f() in {a: 1}) ;');
run('for (f() of [1]) ;');
run('for (f() of []) ;');
run('if (0) f() = 1');
run('for (var i = 0; i < 3; i++) { try { f() += i ? 1 : 2; } catch (e) {} }');
run('with ({}) { f() = 1; }');
run('return (() => f() = 1)()');
run('"use strict"; f() = 1');
run('f() ||= 1');
run('[f()] = []');
run('(0, f()) = 1');
run('new f() = 1');
run('f`` = 1');
run('f?.() = 1');
