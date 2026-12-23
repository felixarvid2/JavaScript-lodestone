// Conditions whose tests are threaded, inverted or compare with a literal in
// one instruction: each form over every type of value.
var log = [];
var values = [undefined, null, true, false, 0, -0, 1, 1.5, NaN, '', 'a', 'ab'.slice(0, 1), 10n, 0n,
    Symbol.iterator, {}, [], function () {}, class {}, /x/];
var types = ['undefined', 'object', 'boolean', 'number', 'bigint', 'string', 'symbol', 'function'];

function bits(tests) {
    var out = '';
    for (var i = 0; i < values.length; i++) out += tests(values[i]) ? 1 : 0;
    print(out);
}

// === and == with a literal, taken and not taken, on either side.
bits(function (v) { if (v === null) return true; return false });
bits(function (v) { if (null !== v) return true; return false });
bits(function (v) { if (v === undefined) return true; return false });
bits(function (v) { if (void 0 !== v) return true; return false });
bits(function (v) { if (v === true) return true; return false });
bits(function (v) { if (v !== false) return true; return false });
bits(function (v) { if (v == null) return true; return false });
bits(function (v) { if (undefined != v) return true; return false });
bits(function (v) { if (v == true) return true; return false });
bits(function (v) { if (v != false) return true; return false });
bits(function (v) { if (null === null && null == undefined && !(null === undefined)) return true; return false });

// typeof with a constant, on either side; one that no type is named.
bits(function (v) { if (typeof v === 'undefined') return true; return false });
bits(function (v) { if ('object' == typeof v) return true; return false });
bits(function (v) { if (typeof v == 'boolean') return true; return false });
bits(function (v) { if ('number' !== typeof v) return true; return false });
bits(function (v) { if (typeof v != 'bigint') return true; return false });
bits(function (v) { if ('string' === typeof v) return true; return false });
bits(function (v) { if (!(typeof v === 'symbol')) return true; return false });
bits(function (v) { if ('function' === typeof v) return true; return false });
bits(function (v) { if (typeof v === 'null') return true; return false });
bits(function (v) { if (typeof v === types[7]) return true; return false });
bits(function (v) { return typeof v === 'string' });
if (typeof missing === 'undefined') print('missing');
if (typeof missing !== 'undefined') print('found');

// Every pair with ===, by register.
var equal = '';
for (var i = 0; i < values.length; i++)
    for (var j = 0; j < values.length; j++) {
        var x = values[i], y = values[j];
        if (x === y) equal += i + '=' + j + ' ';
        if (x !== y === (x === y)) equal += 'both';
    }
print(equal);
var long = 'ab', joined = 'a';
joined += 'b';
if (long === joined) print('same text');
if (2 ** 40 === 1099511627776) print('same double');
if ([1][0] === 1.5 - 0.5) print('same number');

// && and || in conditions, as values and mixed; what is evaluated is logged.
function t(name, value) { log.push(name); return value }
function flush(label) { print(label, log.join('')); log = [] }
for (var i = 0; i < 8; i++) {
    var a = i & 1, b = i & 2, c = i & 4;
    if (t('a', a) && t('b', b) || t('c', c)) log.push('+'); else log.push('-');
    if ((t('a', a) || t('b', b)) && t('c', c)) log.push('+'); else log.push('-');
    if (!(t('a', a) && !t('b', b)) && !(t('c', c) || !t('a', a))) log.push('+'); else log.push('-');
    log.push(t('a', a) && t('b', b) || t('c', c) && 'd' || 'e');
    log.push(String((t('a', a) ? t('b', b) : null) ? 'x' : 'y'));
    if (t('a', a) ? t('b', b) : t('c', c)) log.push('+'); else log.push('-');
    if (t('a', a) ? false : true) log.push('+'); else log.push('-');
    if (t('a', a) && null) log.push('!');
    if (t('a', a) || 1) log.push('+');
    while (t('a', a) && t('b', b)) { log.push('w'); break }
    do { if (t('a', a)) continue; log.push('d') } while (t('b', b) && !(b = 0) && t('c', c) && !(c = 0));
    for (var k = 0; k < 4 && (t('a', a) || k < 2); k++) { if (k === 1 && b) continue; if (k === 3 || c) break; log.push(k) }
    flush(i);
}

// ?. and ?? in conditions and as values.
var objects = [null, undefined, 0, '', { b: null }, { b: { c: 0 } }, { b: { c: 7, f: function () { return this.c } } }];
for (var i = 0; i < objects.length; i++) {
    var o = objects[i];
    if (o?.b) log.push('b');
    if (o?.b?.c) log.push('c');
    if (!o?.b?.c) log.push('n');
    if (o?.b ?? true) log.push('m');
    if ((o ?? false) && o.b) log.push('o');
    if (o?.b?.f?.() === 7) log.push('f');
    log.push(String(o?.b?.c ?? 'none'), String(o ?? 'null'));
    if (o?.b == null) log.push('0');
    flush('o' + i);
}

// switch over mixed cases, falling through, with the value still needed.
function pick(v) {
    switch (v) {
        case 'a': return 'text';
        case 3: return 'three';
        case null: return 'null';
        case undefined: return 'undefined';
        case NaN: return 'never';
        case true: log.push('t');
        case v.length: return 'length';
        case t('called', 1.5): return 'half';
        default: return 'other';
    }
}
print(['a', 3, null, undefined, NaN, true, 1.5, 9, ['a'][0], 'a' + ''].map(pick).join(), log.join());
log = [];

// Loops whose test is a literal comparison.
var list = { v: 1, next: { v: 2, next: { v: 3, next: null } } };
for (var n = list, sum = 0; n !== null; n = n.next) { if (n.v === 2) continue; sum += n.v }
print(sum);
var n = list, steps = 0;
while (n) { n = n.next; steps++ }
do steps++; while (typeof steps === 'number' && steps < 6);
print(steps);

// A test of a binding in its dead zone still throws.
try { (function () { if (z && 1) print('no'); let z = 1 })() } catch (e) { print(e.name) }
try { (function () { (function () { return z ? 1 : 2 })(); let z = 1 })() } catch (e) { print(e.name) }
print((function () { let z = 5; return (function () { return z === 5 && z })() })());

// A jump over a jump that other code leads to as well.
function shared(v) {
    var out = [];
    switch (v) {
        case 1:
        case 2: out.push('few');
        case 3: out.push('three'); break;
        case null:
        case undefined: out.push('none'); break;
        default: out.push('many');
        case 'last': out.push('last');
    }
    for (var i = 0; i < 3; i++) {
        switch (v) { case 1: case 'last': continue; case 2: case i: out.push(i); }
        out.push('.');
    }
    switch (v) { case 1: case 2: break; default: out.push('!') }
    return out.join('');
}
print([1, 2, 3, 4, null, undefined, 'last', 0].map(shared).join(' '));
