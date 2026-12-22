// Built-in iterators stepped without result objects, and those replaced.
function* g(n) { try { for (let i = 0; i < n; i++) yield i; return 99; } finally { print("closed"); } }
print([...g(3)].join(), Math.max(...g(3)));
for (const x of g(5)) if (x === 1) break;
function* outer() { const r = yield* g(2); print("inner returned", r); yield* [7, 8]; }
print(Array.from(outer()).join());
try { const it = (function* () { for (const x of it) yield x; })(); [...it]; } catch (e) { print(e.name); }
const m = new Map([["a", 1], ["b", 2], ["c", 3]]);
for (const [k, v] of m) { print(k, v); if (k === "a") { m.delete("b"); m.set("d", 4); } }
print([...m.keys()].join(), [...m.values()].join(), [...new Set("abca")].join(""));
print([..."a\u{1F600}b"].length, [...[1, , 3].entries()].join("|"));
const typed = new Uint8Array([4, 5]);
let sum = 0; for (const x of typed) sum += x; print(sum);
const proto = Object.getPrototypeOf(new Map().entries()), next = proto.next;
let calls = 0;
proto.next = function () { calls++; return next.call(this); };
for (const x of m) ; print(calls); proto.next = next;
const own = new Set([1, 2]).values(); own.next = () => ({ get done() { calls = -1; return true; } });
for (const x of own) print("never"); print(calls);
// Integer keys spread over a table's buckets.
const big = new Set; for (let i = 0; i < 20000; i++) big.add(i); for (let i = 0; i < 20000; i += 2) big.delete(i);
print(big.size, big.has(0), big.has(-0), big.has(19999), big.has(19998)); big.add(-0); print(Object.is([...big].pop(), 0));
// Traps by their fixed names; invariants for properties that cannot change.
const log = []; const target = { a: 1 }; Object.defineProperty(target, "fixed", { value: 5 });
Object.defineProperty(target, "getless", { set() {} });
const p = new Proxy(target, new Proxy({}, { get(t, k) { log.push(k); return undefined; } }));
p.a; p.b = 2; "a" in p; delete p.b; Object.keys(p); Object.getPrototypeOf(p); Object.isExtensible(p);
print(log.join());
const lie = new Proxy(target, { get: () => 6, set: () => true, has: () => false });
const name = f => { try { return String(f()); } catch (e) { return e.name; } };
print(lie.a, name(() => lie.fixed), name(() => lie.getless), name(() => { lie.fixed = 6; }), "a" in lie, name(() => "fixed" in lie));
"use strict";
const seen = {}; print(Reflect.set({}, "x", 1, seen), seen.x, Reflect.set(target, "fixed", 1), Reflect.set(target, "a", 3), target.a);
function args() { return [this && this.t, new.target === undefined, ...arguments].join(); }
const bound = args.bind({ t: 1 }, 2, 3).bind(null, 4);
print(bound(5, 6), bound.call({ t: 9 }), [7].map(bound).join());
print(`${-2147483648}|${2147483647}|${0}|${-7}é${12}\u{1F600}${3}`, `${1.5}${1e21}${-1e-7}${5e-324}${1125899906842624.2}`);
print(Object.prototype.toString.call(null), Object.prototype.toString.call([]), `${{ [Symbol.toStringTag]: "é漢" }}`);
