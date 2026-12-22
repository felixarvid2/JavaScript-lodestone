# Array / TypedArray methods over sparse, proxied, species and resizable receivers
ELEMS = ['0','1','-0','NaN','"a"','"10"','9','2','undefined','null','true','[1,[2,[3]]]','({})','V(3,"e")','V("x","f")','1n','Infinity','-5']
def arr(r):
    n = r.randrange(0,7)
    e = [r.choice(ELEMS) if r.random()<.8 else '' for _ in range(n)]
    return '[' + ','.join(e) + (',' if e and e[-1]=='' else '') + ']'
def recv(r):
    k = r.randrange(10)
    if k < 3: return arr(r)
    if k == 3: return 'P(%s, "P")' % arr(r)
    if k == 4: return '{length: %s, 0: "z", 2: 7, 3: V(1,"q"), 5: null}' % r.choice(['6','"4"','V(4,"len")','-1','0','4.7'])
    if k == 5: return 'Object.assign(%s, {constructor: {[Symbol.species]: %s}})' % (arr(r), r.choice(['function (n) { log("species " + n); return {s: 1}; }','null','undefined','class extends Array {}','function (n) { return Object.defineProperty([], 0, {value: 9, configurable: false}); }','function(){ return Object.preventExtensions([]); }','Array']))
    if k == 6: return 'Object.defineProperty(%s, %s, {%s, enumerable: true, configurable: %s})' % (arr(r), r.choice(['0','1','2']), r.choice(['get() { log("get"); return 4; }','value: 8, writable: false','set(v) { log("set " + show(v)); }']), r.choice(['true','false']))
    if k == 7: return '(function(){ var a = %s; Object.setPrototypeOf(a, {__proto__: Array.prototype, 1: "proto1", 4: "proto4", get 2() { log("pg2"); return 22; }}); return a; })()' % arr(r)
    if k == 8: return r.choice(['Object.freeze(%s)','Object.seal(%s)','Object.preventExtensions(%s)']) % arr(r)
    return '"héllo"'
def cb(r, a='a'):
    body = r.choice(['return x','return x > 1','return false','return true','return [x, i]','return typeof x',
      'if (i == 0) a.push(99); return x', 'if (i == 1) a.length = 2; return x', 'if (i == 0) delete a[2]; return 1',
      'if (i == 0) a.splice(0, 2); return x', 'if (i == 1) throw new RangeError(); return x', 'if (i == 0) a[a.length + 3] = 1; return !x', 'if (i==0) a.unshift(5); return x == 2', 'if (i==0) Object.freeze(a); return x', 'if (i==0) a.reverse(); return [x]','return {valueOf(){return i}}'])
    return 'function (x, i, a) { log("cb" + i + "=" + show(x, 2)); %s; }' % body
IDX = ['0','1','2','-1','-2','-100','100','NaN','Infinity','-Infinity','1.9','undefined','"1"','V(1,"i")','V(-1,"j")','null']
def args(r, m):
    I = lambda: r.choice(IDX)
    E = lambda: r.choice(ELEMS)
    if m in ('every','some','filter','find','findIndex','findLast','findLastIndex','flatMap','forEach','map'):
        return [cb(r)] + ([r.choice(['{}','1'])] if r.random()<.1 else [])
    if m in ('reduce','reduceRight'):
        return ['function (p, x, i, a) { log("r" + i); if (i == 1) a.length = %d; return show(p) + show(x); }' % r.randrange(0,5)] + ([E()] if r.random()<.5 else [])
    if m in ('sort','toSorted'):
        return r.choice([[],[],['undefined'],['function (a, b) { return (a > b) - (a < b); }'],['function (a, b) { return 0; }'],['null'],['1']])
    if m in ('at','flat'): return [I()][:r.randrange(2)]
    if m in ('indexOf','lastIndexOf','includes'): return [E(), I()][:r.randrange(3)]
    if m in ('slice','copyWithin','fill','splice','toSpliced'):
        a = [I(), I(), I()] 
        if m == 'fill': a[0] = E()
        if m in ('splice','toSpliced') and r.random()<.6: a = a[:2] + [E() for _ in range(r.randrange(3))]
        return a[:r.randrange(len(a)+1)]
    if m == 'with': return [I(), E()][:r.randrange(3)]
    if m == 'join': return [r.choice(['"-"','undefined','V("+","sep")','null'])][:r.randrange(2)]
    if m in ('push','unshift','concat'): return [r.choice([E(), arr(r), '{length:1, 0:2, [Symbol.isConcatSpreadable]: true}', 'P([5,6],"Q")']) for _ in range(r.randrange(3))]
    return []
AM = ['at','concat','copyWithin','entries','every','fill','filter','find','findIndex','findLast','findLastIndex','flat','flatMap','forEach','includes','indexOf','join','keys','lastIndexOf','map','pop','push','reduce','reduceRight','reverse','shift','slice','some','sort','splice','toReversed','toSorted','toSpliced','toString','unshift','values','with']
TA = ['Int8Array','Uint8Array','Uint8ClampedArray','Int16Array','Uint16Array','Int32Array','Uint32Array','Float32Array','Float64Array','BigInt64Array','BigUint64Array']
TM = ['at','copyWithin','entries','every','fill','filter','find','findIndex','findLast','findLastIndex','forEach','includes','indexOf','join','keys','lastIndexOf','map','reduce','reduceRight','reverse','set','slice','some','sort','subarray','toReversed','toSorted','toString','values','with']
def one(r):
    if r.random() < .55:
        m = r.choice(AM)
        rc = recv(r)
        if m in ('sort','toSorted'): rc = rc.replace('V(3,"e")','3').replace('V("x","f")','"x"')
        x = 'var a = %s; var res = Array.prototype.%s.call(a%s);' % (rc, m, ''.join(', '+s for s in args(r,m)))
        if m in ('entries','keys','values'): x += ' res = [...res];'
        return x + ' log(show(res)); log(show(a));'
    k = r.randrange(14)
    if k == 0:
        return 'var a = Array.from(%s%s); log(show(a));' % (r.choice(['{length: V(3,"l"), 1: 2}','"abc"','new Set([1,2])','P([1,2],"F")','{[Symbol.iterator]() { var i=0; return {next() { log("next"); return {done: i>2, value: i++}; }, return() { log("return"); return {}; }}; }}']), r.choice(['', ', (x, i) => { log("m" + i); if (i == 1) throw new TypeError(); return x; }', ', x => [x]', ', 1']))
    if k == 1:
        return 'var res = Array.%s.call(%s, %s); log(show(res));' % (r.choice(['of','from']), r.choice(['function (n) { log("ctor " + n); }','Object','null','Array','class extends Array {}']), r.choice(['[1,2]','{length:2}','3']))
    # typed arrays
    T = r.choice(TA)
    big = 'Big' in T
    E = (['1n','-1n','2n**63n','0n','V(5n,"b")','"7"','true','1'] if big else ['0','1','-1','255','256','-129','1.5','2.5','NaN','-0','1e10','"3"','V(9,"v")','undefined','null','1n','Infinity','65535','3.4028236e38'])
    n = r.randrange(0,7)
    vals = ','.join(r.choice(E[:4]) for _ in range(n))
    bpe = {'Int8Array':1,'Uint8Array':1,'Uint8ClampedArray':1,'Int16Array':2,'Uint16Array':2,'Int32Array':4,'Uint32Array':4,'Float32Array':4,'Float64Array':8,'BigInt64Array':8,'BigUint64Array':8}[T]
    mk = r.randrange(5)
    if mk <= 1: setup = 'var buf = null; var a = new %s([%s]);' % (T, vals)
    elif mk == 2: setup = 'var buf = new ArrayBuffer(%d, {maxByteLength: %d}); var a = new %s(buf); a.set([%s].slice(0, a.length));' % (4*bpe, 8*bpe, T, vals)
    elif mk == 3: setup = 'var buf = new ArrayBuffer(%d, {maxByteLength: %d}); var a = new %s(buf, %d, %d);' % (6*bpe, 8*bpe, T, bpe, 3)
    else: setup = 'var buf = new ArrayBuffer(%d); var a = new %s(buf, %d);' % (4*bpe, T, bpe)
    shrink = r.choice(['buf && buf.resizable && buf.resize(%d)' % (r.randrange(0,9)*bpe), 'buf && buf.resizable && buf.resize(%d)' % (r.randrange(0,9)), 'buf && buf.transfer()', 'buf && buf.resizable && buf.resize(%d)' % (8*bpe), '0'])
    obj = '{valueOf() { log("shrink"); %s; return %s; }}' % (shrink, '1n' if big else '1')
    iobj = '{valueOf() { log("shrinkI"); %s; return %s; }}' % (shrink, r.choice(['0','1','2','-1']))
    def I(): return iobj if r.random()<.25 else r.choice(IDX)
    def El(): return obj if r.random()<.3 else r.choice(E)
    if k < 11:
        m = r.choice(TM)
        ar = args(r, m)
        if m in ('indexOf','lastIndexOf','includes'): ar = [El(), I()][:r.randrange(3)]
        elif m == 'fill': ar = [El(), I(), I()][:r.randrange(4)]
        elif m in ('slice','subarray','copyWithin'): ar = [I(), I(), I()][:r.randrange(4)]
        elif m == 'with': ar = [I(), El()][:r.randrange(3)]
        elif m == 'at': ar = [I()]
        elif m == 'join': ar = [r.choice([ '"-"', '{toString() { %s; return ":"; }}' % shrink])]
        elif m == 'set': ar = [r.choice(['[%s]' % ','.join(r.choice(E) for _ in range(r.randrange(4))), 'a.subarray(1)', 'new Uint8Array(buf || 2)', 'new Float64Array(2)', 'new BigInt64Array(2)', '{length: 2, get 0() { %s; return %s; }, 1: %s}' % (shrink, El(), El())]), I()][:r.randrange(1,3)]
        elif m in ('sort','toSorted'): ar = r.choice([[],['function (x, y) { %s; return x < y ? -1 : x > y ? 1 : 0; }' % shrink]])
        cbs = m in ('every','some','filter','find','findIndex','findLast','findLastIndex','forEach','map')
        if cbs: ar = ['function (x, i, a) { log("cb" + i + "=" + show(x)); if (i == 0) { %s; } return %s; }' % (shrink, r.choice(['x','true','false','i % 2']) if not big else r.choice(['x','1n']))]
        if m in ('reduce','reduceRight'): ar = ['function (p, x, i) { if (i == 1) { %s; } return show(p) + show(x); }' % shrink, '""']
        pre = ''
        if r.random()<.15: pre = shrink + ';'
        if r.random()<.1: pre += 'a.constructor = {[Symbol.species]: function (...z) { log("sp" + z.length); %s; return new %s(%s); }};' % (shrink if r.random()<.5 else '', r.choice(TA[:9]) if not big else 'BigInt64Array', r.choice(['1','3','8','0']))
        x = '%s %s var res = %s.prototype.%s.call(a%s);' % (setup, pre, T, m, ''.join(', '+s for s in ar))
        if m in ('entries','keys','values'): x += ' %s; res = [...res];' % shrink
        return x + ' log(show(res)); log(show(a));'
    if k == 11:
        return '%s a[%s] = %s; log(show(Reflect.defineProperty(a, %s, {value: %s}))); log(show(Object.keys(a))); log(show(a)); log(show(%s in a)); log(show(delete a[0]))' % (setup, r.choice(['0','"-0"','"1.5"','10','-1','"NaN"','"00"']), El(), r.choice(['0','"-0"','9','"1.0"']), El(), r.choice(['0','9','"-0"','"Infinity"']))
    if k == 12:
        return '%s var res = new %s(%s); log(show(res))' % (setup, r.choice(TA), r.choice(['a','a, 0','buf || 4','{length: V(2,"l"), 0: V(1,"z")}','[1,2]','new Set([3])','a.subarray(1, 3)','buf || 1, %s, %s' % (I(), I())]))
    d = r.choice(['getInt8','getUint8','getInt16','getUint16','getInt32','getUint32','getFloat32','getFloat64','getBigInt64','getBigUint64'])
    return 'var buf = new ArrayBuffer(12, {maxByteLength: 16}); var dv = new DataView(buf%s); dv.%s(%s, %s, %s); log(show(dv.%s(%s, %s))); log(show(new Uint8Array(buf))); log(show(dv.byteLength))' % (r.choice(['',', 2',', 2, 8']), d.replace('get','set'), r.choice(['0','1','4','8','-1','11','12']), '{valueOf(){ %s; return %s; }}' % (shrink, '-3n' if 'Big' in d else '-3.7'), r.choice(['true','false','']) or 'false', d, r.choice(['0','1','4','8']), r.choice(['true','false']))
def gen(r):
    return '\n'.join('try { (function(){ %s })(); } catch (e) { log("!" + en(e)); }' % one(r) for _ in range(3))
