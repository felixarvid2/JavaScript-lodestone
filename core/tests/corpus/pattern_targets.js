// The targets of a pattern: `var` names, a `with` around them, and what a rest
// leaves out.
var log = [];
function source(values) {
  return new Proxy(values, {
    get(target, key) { log.push("get " + String(key)); return target[key]; },
    ownKeys(target) { log.push("keys"); return Reflect.ownKeys(target); },
    getOwnPropertyDescriptor(target, key) {
      log.push("desc " + String(key));
      return Reflect.getOwnPropertyDescriptor(target, key);
    },
  });
}
function show(label, value) { print(label, JSON.stringify(value), log.join(",")); log = []; }

(function () {
  var { a, b = 2, c: { d } } = source({ a: 1, c: { d: 4 } });
  show("var", [a, b, d]);
  var [x, y = 5, ...z] = [1, undefined, 3, 4];
  show("array", [x, y, z]);
})();
(function () {
  var { a, b, ...rest } = source({ a: 1, b: 2, c: 3, 0: 4 });
  show("rest", [a, b, rest]);
  var { a: { q, ...inner }, ...outer } = { a: { q: 1, r: 2 }, s: 3 };
  show("nested rest", [q, inner, outer]);
  var { ...all } = { a: 1, b: 2 };
  show("only rest", all);
})();
(function () {
  let k = "b", n = 0;
  let { a, [(n++, k)]: v, ...rest } = source({ a: 1, b: 2, c: 3 });
  show("computed", [a, v, n, rest]);
  let { a: w = [1, 2][1], c: [u] = [k], ...more } = { d: 6 };
  show("brackets", [w, u, more]);
  let { "a": s, 1: one, ...others } = { a: "s", 1: 1, 2: 2 };
  show("quoted", [s, one, others]);
})();
(function () {
  var target = {}, a, rest;
  ({ a, ...rest } = { a: 1, b: 2 });
  show("assign", [a, rest]);
  ({ a: target.x, ...target.rest } = { a: 1, b: 2 });
  show("members", target);
  ({ a: target["y"], ["b"]: target.z, ...target["more"] } = { a: 1, b: 2, c: 3 });
  show("computed members", target);
})();
(function ({ a, ...rest }, [b, ...tail]) {
  show("parameters", [a, rest, b, tail]);
})({ a: 1, c: 2 }, [3, 4, 5]);
(function () {
  // The Reference is resolved before the value is read.
  var scope = { a: 0, r: 0 };
  with (scope) {
    var { a } = { get a() { delete scope.a; return 7; } };
    var { b, ...r } = { b: 1, c: 2 };
  }
  show("with", [scope, a, b, r]);
})();
(function () {
  eval("var e = 1");
  var { e, f } = { e: 2, f: 3 };
  show("eval", [e, f]);
})();
(function () {
  let symbol = Symbol("s");
  let { a, ...rest } = { a: 1, [symbol]: 2, __proto__: { p: 1 } };
  show("symbol", [rest[symbol], rest.p === undefined, Object.keys(rest)]);
  try { var { a: missing, ...none } = null; } catch (error) { show("null", error.name); }
})();
var { g1, ...g2 } = { g1: 1, h: 2 };
show("global", [g1, g2, globalThis.g1, "g2" in globalThis]);
for (var { i, ...left } of [{ i: 1, j: 2 }]) show("for-of", [i, left]);
try { throw { m: 1, n: 2 }; } catch ({ m, ...left }) { show("catch", [m, left]); }
