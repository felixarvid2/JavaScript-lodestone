// toReversed, toSorted, toSpliced and with read with Get alone: no [[HasProperty]].
var log = [];
function watch() {
  log = [];
  return new Proxy([3, , 1], {
    has(t, k) { log.push('has ' + String(k)); return k in t; },
    get(t, k) { log.push('get ' + String(k)); return t[k]; },
  });
}
function run(name, args) {
  var result = Array.prototype[name].apply(watch(), args);
  print(name, result.join(), '|', log.join());
}
run('toReversed', []);
run('toSorted', []);
run('toSpliced', [1, 1]);
run('with', [0, 9]);

// %TypedArray%.prototype.set checks the range before the content type.
function thrown(f) { try { f(); return 'no error'; } catch (e) { return e.name; } }
print(thrown(() => new BigInt64Array(2).set(new Uint8Array(2), 1)));
print(thrown(() => new BigInt64Array(2).set(new Uint8Array(2), Infinity)));
print(thrown(() => new BigInt64Array(2).set(new Uint8Array(2))));
