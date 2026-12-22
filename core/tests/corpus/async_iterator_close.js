// Leaving a `for await` by break, continue or return awaits the iterator's
// `return()` (AsyncIteratorClose); a sync `for of` in an async generator does
// not await.
var log = print;
var out = [];
function it(ret) { var i = 0; return { [Symbol.asyncIterator]() { return this }, next() { return Promise.resolve({value: ++i, done: i > 3}) }, return() { out.push('return'); return ret(); } }; }
function syncit(ret) { var i = 0; return { [Symbol.iterator]() { return this }, next() { return {value: ++i, done: i > 3} }, return() { out.push('sreturn'); return ret(); } }; }
var rets = { ok: () => Promise.resolve({}), num: () => 1, prim: () => Promise.resolve(1), rej: () => Promise.reject('R'), thr: () => { throw 'T' }, obj: () => ({ get then() { out.push('get-then'); return undefined } }), pend: () => new Promise(r => Promise.resolve().then(() => { out.push('resolving'); r({}) })) };
var forms = {
  brk: async (x) => { for await (const v of x) { break; } out.push('after'); return 'v' },
  cont: async (x) => { a: for (const q of [1]) for await (const v of x) { continue a; } out.push('after'); return 'v' },
  ret: async (x) => { for await (const v of x) { return 'r' } },
  lab: async (x) => { l: { for await (const v of x) { break l; } } return 'v' },
  genret: async (x) => { var g = (async function* () { for await (const v of x) { yield v } })(); await g.next(); var r = await g.return(9); return r.value },
  genret2: async (x) => { var g = (async function* () { for await (const v of x) { return 7 } })(); var r = await g.next(); return r.value },
  genbrk: async (x) => { var g = (async function* () { for await (const v of x) { break } })(); var r = await g.next(); return r.done },
};
var syncforms = {
  sgenret: async (x) => { var g = (async function* () { for (const v of x) { yield v } })(); await g.next(); var r = await g.return(9); return r.value },
  sgenret2: async (x) => { var g = (async function* () { for (const v of x) { return 7 } })(); var r = await g.next(); return r.value },
  sfa: async (x) => { for await (const v of x) { break } return 'v' },
  sdest: async (x) => { var g = (async function* () { var [a] = x; yield a; })(); var r = await g.next(); return r.value },
  sdestret: async (x) => { var g = (async function* () { var [a = yield 1] = x; })(); await g.next(); var r = await g.return(3); return r.value },
};
var list = [];
for (let f in forms) for (let k in rets) list.push([f, k, forms[f], () => it(rets[k])]);
for (let f in syncforms) for (let k in rets) list.push([f, k, syncforms[f], () => syncit(k === 'obj' ? () => ({}) : rets[k])]);
(function run(i) {
  if (i >= list.length) return;
  var [f, k, fn, mk] = list[i]; out = [];
  var x = mk(); if (f === 'sdestret') x = syncit(rets[k]); if (f === 'sdestret') { x.next = () => ({value: undefined, done: false}) }
  fn(x).then(v => out.push('ok ' + v), e => out.push('no ' + (e && e.name || e)));
  var t = 0; (function w() { if (++t < 15) Promise.resolve().then(() => { out.push('-'); w() }); else { log(f + ' ' + k + ': ' + out.join(' ').replace(/( -)+$/, '')); run(i + 1) } })();
})(0);
