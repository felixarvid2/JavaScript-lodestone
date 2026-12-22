// The array methods on dense arrays, with holes, and on what looks like one.
var show = a => { var r = []; for (var i = 0; i < a.length; i++) r.push(i in a ? String(a[i]) : "_"); return a.length + ":" + r.join(); };
var name = f => { try { return f(); } catch (e) { return e.name; } };
function trial(make) {
  for (var [m, ...args] of [["splice"], ["splice", 1], ["splice", 0, 2], ["splice", 1, 1, "x"], ["splice", 1, 0, "x", "y", "z"],
    ["splice", -2, 1, "p", "q"], ["splice", 9, 1, "end"], ["splice", 0, 9, 1, 2, 3], ["unshift"], ["unshift", 1], ["unshift", 1, 2, 3, 4, 5, 6],
    ["concat", [1, , 3], 4, [[5]]], ["concat"], ["slice", 1, 3], ["slice", -2], ["indexOf", 2], ["indexOf", undefined], ["indexOf", "b", -1],
    ["lastIndexOf", 2], ["lastIndexOf", 2, -2], ["lastIndexOf", 1, -9], ["includes", undefined], ["includes", NaN], ["indexOf", NaN], ["includes", -0],
    ["reverse"], ["shift"], ["map", x => x + x], ["filter", x => x !== 2], ["reduce", (a, b) => a + "" + b, ""], ["reduceRight", (a, b) => a + "" + b],
    ["forEach", x => x], ["find", x => x === undefined], ["findLastIndex", x => x === 2]]) {
    var a = make();
    var r = name(() => a[m](...args));
    print(m, args.map(String).join("/"), Array.isArray(r) ? show(r) : String(r), show(a));
  }
}
trial(() => [1, 2, "b", 2, 0, NaN]);
trial(() => [1, , 2, , ,]);
trial(() => []);
trial(() => { var a = [3, 2, 1]; a.length = 5; return a; });
trial(() => Object.freeze([1, 2]));
trial(() => ({ length: 3, 0: 2, 2: 1, __proto__: Array.prototype }));
trial(() => { var a = [1, 2, 3]; Object.defineProperty(a, "length", { writable: false }); return a; });
// A callback, getter or conversion that changes the array it walks.
var a = [1, 2, 3, 4]; print(show(a.map((x, i) => { if (i === 1) a.length = 3; return x; })));
a = [1, 2, 3, 4]; print(show(a.splice({ valueOf() { a.length = 2; return 1; } }, 2, "n")), show(a));
a = [1, 2, 3, 4]; print(a.indexOf(3, { valueOf() { a.length = 1; return 0; } }), a.includes(undefined, { valueOf() { a.length = 0; return 0; } }));
class Sub extends Array {} a = Sub.from([1, 2, 3]); print(a.splice(0, 1).constructor.name, a.concat([4]) instanceof Sub, a.slice(1).constructor === Sub, show(a));
a = [1]; a.constructor = { [Symbol.species]: function (n) { return { made: n }; } }; print(JSON.stringify(a.splice(0, 1)), JSON.stringify([1].concat.call(a, 5)));
var spread = [1, 2]; spread[Symbol.isConcatSpreadable] = false; print([0].concat(spread, { length: 2, 1: "k", [Symbol.isConcatSpreadable]: true }).length);
a = [5, 6]; print(show(a.concat(a, a)), show(a.concat(new Array(3), 7)));
a = [1, 2, 3]; a.push(a); print(a.indexOf(a), [1n, "ab"].indexOf(1n), [1n, "ab"].indexOf("a" + "b"), [null, undefined].indexOf(undefined));
// Long moves, and queues used from both ends.
a = []; for (var i = 0; i < 3000; i++) { a.unshift(i); if (i % 3 === 0) a.splice(i >> 1, 1); if (i % 7 === 0) a.splice(5, 2, "s", "t", "u"); }
print(a.length, a[0], a[7], a[1000], a[a.length - 1]);
// From here an index may be inherited.
Array.prototype[1] = "proto";
trial(() => [1, , 2]);
print(show([0].concat([, , 9])), [, ,].indexOf("proto"), [, ,].includes("proto"));
delete Array.prototype[1];
