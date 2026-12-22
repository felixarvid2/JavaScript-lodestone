if (typeof print === 'undefined') globalThis.print = (...a) => process.stdout.write(a.join(' ') + '\n');
var LOG = [];
function log(s) { if (LOG.length < 200) LOG.push(typeof s === 'string' ? s.toWellFormed() : s); }
function show(v, d) {
  d = d || 0;
  if (v === null) return 'null';
  switch (typeof v) {
    case 'undefined': return 'u';
    case 'number': return Object.is(v, -0) ? '-0' : String(v);
    case 'bigint': return v + 'n';
    case 'string': v = v.replace(/\[native code\][\s\S]*/, '[nc]').replace(/ GMT\S* \([^)]*\)/g, ''); return JSON.stringify(v.length > 300 ? v.slice(0, 300) + '..' + v.length : v);
    case 'boolean': return String(v);
    case 'symbol': return 'sym(' + String(v.description) + ')';
  }
  if (d > 3) return '*';
  try {
    if (typeof v === 'function') return 'fn';
    if (v instanceof Error) return 'E:' + v.constructor.name;
    if (ArrayBuffer.isView(v)) {
      var o = [];
      if (v instanceof DataView) return 'DV';
      for (var i = 0; i < v.length && i < 40; i++) o.push(show(v[i], d + 1));
      return v[Symbol.toStringTag] + '(' + v.length + ')[' + o.join() + ']';
    }
    if (v instanceof ArrayBuffer) return 'AB' + v.byteLength + (v.detached ? 'd' : '') + (v.resizable ? 'r' : '');
    if (v instanceof Map) return 'Map{' + Array.from(v, e => show(e[0], d + 1) + '=>' + show(e[1], d + 1)).join() + '}';
    if (v instanceof Set) return 'Set{' + Array.from(v, e => show(e, d + 1)).join() + '}';
    if (v instanceof RegExp) return '/' + v.source + '/' + v.flags + '@' + v.lastIndex;
    if (v instanceof Date) return 'D' + v.getTime();
    var keys = Reflect.ownKeys(v), out = [];
    if (keys.length > 10) keys.sort((a, b) => String(a) < String(b) ? -1 : 1);
    for (var j = 0; j < keys.length && j < 40; j++) {
      var k = keys[j];
      var p = Reflect.getOwnPropertyDescriptor(v, k);
      if (!p) continue;
      var f = (p.writable === false ? '!w' : '') + (p.enumerable ? '' : '!e') + (p.configurable ? '' : '!c');
      out.push(JSON.stringify(String(k)) + f + ':' + ('value' in p ? show(p.value, d + 1) : 'acc'));
    }
    var pr = Object.getPrototypeOf(v);
    var tag = pr === null ? 'N' : pr === Object.prototype || pr === Array.prototype ? '' : (pr.constructor && pr.constructor.name) || '?';
    return tag + (Array.isArray(v) ? '[' : '{') + out.join() + (Array.isArray(v) ? ']' : '}');
  } catch (e) { return '!' + en(e); }
}
function en(e) { try { return e instanceof Error ? e.constructor.name : 'thrown ' + show(e, 3); } catch (x) { return '?'; } }
function run(id, f) {
  LOG.length = 0;
  var r;
  try { r = show(f()); } catch (e) { r = 'throw ' + en(e); }
  if (typeof process !== 'undefined' && process.env.DBG && r.startsWith("throw")) { try { f(); } catch (e) { print(e.stack); } }
  print(id + ' ' + r + (LOG.length ? ' | ' + LOG.join(' ') : ''));
}
// observable values
function V(x, n) { return { valueOf() { log(n + '.valueOf'); return x; }, toString() { log(n + '.toString'); return String(x); } }; }
function P(o, n) {
  var h = {};
  for (const t of ['get','set','has','deleteProperty','defineProperty','getOwnPropertyDescriptor','ownKeys','getPrototypeOf','setPrototypeOf','isExtensible','preventExtensions','apply','construct'])
    h[t] = function (...a) { log(n + '.' + t + (typeof a[1] === 'string' || typeof a[1] === 'symbol' ? ':' + String(a[1]) : '')); return Reflect[t](...a); };
  return new Proxy(o, h);
}
