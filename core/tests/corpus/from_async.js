// Array.fromAsync: async and sync iterables, array-likes, mapping, closing.
var log = [];
function show(name, promise) {
  return promise.then(
    function (v) { log.push(name + " " + JSON.stringify(v)); },
    function (e) { log.push(name + " threw " + e); });
}
async function* gen() { try { yield 1; yield 2; } finally { log.push("gen closed"); } }
function boom() { throw "boom"; }
function Ctor() { this.made = true; }
(async function () {
  await show("async", Array.fromAsync(gen()));
  await show("sync", Array.fromAsync([Promise.resolve(3), 4]));
  await show("like", Array.fromAsync({ length: 2, 0: Promise.resolve("a"), 1: "b" }));
  await show("map", Array.fromAsync(gen(), async function (v, k) { return v * 10 + k; }));
  await show("close", Array.fromAsync(gen(), boom));
  await show("reject", Array.fromAsync([Promise.reject("no")]));
  await show("null", Array.fromAsync(null).catch(function (e) { throw e.name; }));
  await show("mapper", Array.fromAsync([], 1).catch(function (e) { throw e.name; }));
  await show("ctor", Array.fromAsync.call(Ctor, [5]));
  print(log.join("\n"));
})();
