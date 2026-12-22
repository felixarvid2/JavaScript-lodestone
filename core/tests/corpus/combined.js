// The forms the loop runs together: `heap[(x + k) >> s]`, `(a + b) | 0` and
// `x / k`, with operands that hit and operands that miss.
var log = [];
function show(v) {
  return typeof v === 'bigint' ? v + 'n' : typeof v === 'symbol' ? 'symbol' : Object.is(v, -0) ? '-0' : String(v);
}
function run(name, f) {
  var r;
  try { r = f(); r = Array.isArray(r) ? r.map(show).join() : show(r); } catch (e) { r = e.name; }
  print(name + ' ' + r + ' ' + log.join(''));
  log = [];
}
var getters = {
  addShift: function (a, x) { return a[(x + 1) >> 1]; },
  shift: function (a, x) { return a[x >> 2]; },
  add: function (a, x) { return a[x + 1]; },
  subtract: function (a, x) { return a[(x + -6) >> 1]; },
  overflow: function (a, x) { return a[x + 2147483647]; },
  kept: function (a, x) { var y; return [a[y = (x + 1) >> 1], y]; },
  same: function (a, x) { x = x >> 1; return [a[x], x]; },
};
var setters = {
  addShift: function (a, x, v) { a[(x + 1) >> 1] = v; return a[(x + 1) >> 1]; },
  shift: function (a, x, v) { 'use strict'; a[x >> 2] = v; return a[x >> 2]; },
  self: function (a, x) { a[x >> 1] = x; return a[x >> 1]; },
};
var sums = {
  registers: function (x, y) { return (x + y) | 0; },
  immediate: function (x) { return (x + 5) | 0; },
  kept: function (x, y) { var z = x + y, w = z | 0; return [z, w]; },
};
var quotients = {
  four: function (x) { return x / 4; },
  minus: function (x) { return x / -3; },
  zero: function (x) { return x / 0; },
};
var converts = { valueOf: function () { log.push('v'); return 3; } };
function objects() {
  return [
    new Int8Array([1, -2, 300, 4]), new Uint8ClampedArray([1, -2, 300, 4]), new Uint16Array([1, -2, 300, 4]),
    new Uint32Array([1, -2, 300, 4]), new Float32Array([1.5, -2.5, 3, 4]), new Float64Array([1.5, NaN, -0, 4]),
    new BigInt64Array([1n, -2n, 3n, 4n]), new Int32Array(new ArrayBuffer(8, { maxByteLength: 16 })),
    [1, 2, , 4], { 0: 'a', 1: 'b' }, 'hello', Object.freeze([1, 2, 3, 4]), null, 5,
  ];
}
var operands = [0, 1, 5, -1, -7, 2147483647, -2147483648, 1.5, NaN, '3', null, converts, 2n];
var values = [7, -1, 70000, 1.7, 4294967297, '5', converts, 3n];
for (var x of operands) {
  objects().forEach(function (a, i) {
    for (var name in getters) run('get ' + name + ' ' + i, function () { return getters[name](a, x); });
  });
  for (var y of operands) for (var name in sums) run('sum ' + name, function () { return sums[name](x, y); });
  for (var name in quotients) run('quotient ' + name, function () { return quotients[name](x); });
}
for (var x of [0, 5, 7, -1, converts]) for (var v of values) objects().forEach(function (a, i) {
  for (var name in setters) run('set ' + name + ' ' + i, function () { return setters[name](a, x, v); });
});
var detached = new Int32Array(4);
detached.buffer.transfer();
run('detached', function () { return [getters.shift(detached, 0), setters.shift(detached, 0, 5)]; });
