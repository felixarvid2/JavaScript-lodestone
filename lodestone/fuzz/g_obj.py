# Object / Reflect / JSON / Map / Set / Symbol / Date / property order
KEYS = ['"a"','"b"','0','1','"01"','"-0"','4294967295','4294967294','"__proto__"','"constructor"','Symbol.for("s")','Symbol.iterator','"length"','"x y"','""','2147483648','"1e3"','-1','"\\ud800"']
def val(r, d=0):
    k = r.randrange(16 if d < 2 else 8)
    if k < 6: return r.choice(['1','"s"','null','true','undefined','-0','NaN','1.5','"\\u0001\\n\\"\\ud800"','1e21','Infinity'])
    if k == 6: return r.choice(['1n','Symbol("z")','function(){}','new Date(0)','new Number(3)','new String("q")','new Boolean(false)','/r/g','Object(2n)','new Map([[1,2]])'])
    if k == 7: return 'V(%s,"v")' % r.choice(['1','"k"'])
    if k < 10: return obj(r, d+1)
    if k < 12: return '[%s]' % ','.join(val(r, d+1) if r.random()<.85 else '' for _ in range(r.randrange(4)))
    if k == 12: return 'P(%s, "P%d")' % (obj(r,d+1) if r.random()<.6 else '[%s]' % val(r,d+1), r.randrange(9))
    if k == 13: return '{toJSON(k) { log("toJSON:" + String(k)); return %s; }}' % val(r,d+1)
    if k == 14: return '{get g() { log("g"); return %s; }, b: 1}' % val(r,d+1)
    return '{__proto__: %s, own: 1}' % obj(r,d+1)
def obj(r, d=0):
    props = []
    for _ in range(r.randrange(5)):
        k = r.choice(KEYS)
        c = r.random()
        if c < .7: props.append('[%s]: %s' % (k, val(r,d+1)))
        elif c < .8: props.append('get [%s]() { log("get"); return 1; }' % k)
        elif c < .85: props.append('__proto__: %s' % r.choice(['null','{inh: 1}','[9]']))
        else: props.append('set [%s](v) { log("set"); }' % k)
        if props[-1].startswith('__proto__') and any(p.startswith('__proto__') for p in props[:-1]): props.pop()
    return '{' + ', '.join(props) + '}'
def desc(r):
    p = []
    for n in ['value','writable','get','set','enumerable','configurable']:
        if r.random()<.25:
            p.append('%s: %s' % (n, r.choice(['function(){ return 2 }','undefined','1']) if n in ('get','set') else r.choice(['true','false','1','0']) if n!='value' else val(r,2)))
    d = '{' + ', '.join(p) + '}'
    if r.random()<.2: d = 'P(%s, "D")' % d
    return d
def target(r):
    k = r.randrange(9)
    if k<3: return obj(r)
    if k==3: return '[%s]' % ','.join(val(r,2) for _ in range(r.randrange(4)))
    if k==4: return 'P(%s, "T")' % (obj(r) if r.random()<.6 else '[1,2]')
    if k==5: return r.choice(['function f(a, b){}','"str"','5','new String("ab")','(function(){ return arguments; })(1,2)','(function(a){ "use strict"; return arguments; })(1)','new Int8Array(2)','globalThis.Math','class { static x = 1; static #p; m(){} }','(()=>0).bind(null)'])
    if k==6: return 'Object.freeze(%s)' % obj(r)
    if k==7: return r.choice(['null','undefined','Symbol()','new Uint8Array(new ArrayBuffer(4, {maxByteLength: 8}))'])
    return 'Object.preventExtensions(%s)' % obj(r)
def trapproxy(r):
    t = r.choice(['ownKeys','getOwnPropertyDescriptor','defineProperty','has','get','set','deleteProperty','getPrototypeOf','setPrototypeOf','isExtensible','preventExtensions'])
    ret = {'ownKeys': ['[]','["a"]','["a","a"]','[1]','{length:1,0:"b"}','["a","b",Symbol.iterator]','null'],
     'getOwnPropertyDescriptor': ['undefined','{value:1,configurable:true}','{value:1,configurable:false}','{value: 2}','1','{get(){}, configurable:true}'],
     'getPrototypeOf': ['null','Array.prototype','1','{}'], 'get':['1','undefined','"g"']}.get(t, ['true','false','1','""'])
    return 'new Proxy(%s, {%s() { log("trap %s"); return %s; }})' % (r.choice([obj(r), 'Object.freeze({a:1})','Object.preventExtensions({a:1})','Object.defineProperty({}, "a", {value: 1, configurable: false})','[1]','{a:1}']), t, t, r.choice(ret))
def one(r):
    k = r.randrange(10)
    if k < 3:
        t = target(r) if r.random()<.75 else trapproxy(r)
        key = r.choice(KEYS)
        f = r.choice(['Object.keys(o)','Object.entries(o)','Object.values(o)','Object.getOwnPropertyNames(o)','Object.getOwnPropertySymbols(o)','Object.getOwnPropertyDescriptors(o)','Reflect.ownKeys(o)',
          'Object.assign({}, o)','Object.assign(o, %s)' % val(r), '({...o})','Object.freeze(o)','Object.seal(o)','Object.isFrozen(o)','Object.isSealed(o)','Object.preventExtensions(o)','Reflect.preventExtensions(o)','Reflect.isExtensible(o)',
          'Object.defineProperty(o, %s, %s)' % (key, desc(r)), 'Reflect.defineProperty(o, %s, %s)' % (key, desc(r)), 'Object.defineProperties(o, {[%s]: %s, b: %s})' % (key, desc(r), desc(r)), 'Object.create(%s, {[%s]: %s})' % (r.choice(['o','null']), key, desc(r)),
          'Reflect.get(o, %s, %s)' % (key, r.choice(['o','1','{}'])), 'Reflect.set(o, %s, 5, %s)' % (key, r.choice(['o','1','{}','[]','P({}, "R")','Object.freeze({a:1})','{get a(){return 1}}'])), 'Reflect.has(o, %s)' % key, '%s in o' % key, 'delete o[%s]' % key, 'o[%s]' % key, '(o[%s] = 7, o)' % key,
          'Reflect.deleteProperty(o, %s)' % key, 'Reflect.getPrototypeOf(o)', 'Object.setPrototypeOf(o, %s)' % r.choice(['null','null','{p:1}','1','P({}, "PP")']), 'Object.fromEntries(Object.entries(o))', 'Object.groupBy([1,2,3], x => x %% 2 ? %s : o)' % key, 'Map.groupBy([1,2,3], x => x > 1 ? o : -0)',
          'Object.prototype.toString.call(o)', 'Object.hasOwn(o, %s)' % key, 'o.propertyIsEnumerable(%s)' % key, '(function(){ var out = []; for (var k in o) { out.push(k); if (out.length == 1) { delete o.b; o.zz = 1; o[0] = 1 } } return out })()', 'Object.prototype.__lookupGetter__.call(o, %s)' % key, 'String(o)', 'o + ""', '+o', '`${o}`', 'Array.from(o)', 'Object.is(o, o)', 'Array.isArray(o)', 'Reflect.apply(Array.prototype.slice, o, [])', 'Reflect.construct(Array, o)', 'Reflect.construct(function(){ return new.target.name }, [], o)', 'Function.prototype.apply.call(Math.max, null, o)', 'Function.prototype.bind.call(o).name', 'o instanceof Object', 'o instanceof o', 'typeof o'])
        return 'var o = %s; var res = %s; log(show(res)); log(show(o));' % (t, f)
    if k < 6:
        v = val(r)
        rep = r.choice(['undefined','null','["a", "b", 1, 1, "a"]','[new String("a"), new Number(0), Symbol(), {}]','function (k, v) { log("rep:" + k); return v; }','function (k, v) { return typeof v === "number" ? v + 1 : typeof v === "bigint" ? "B" : v; }','P(["a","__proto__"], "RA")','1'])
        sp = r.choice(['undefined','0','2','10','20','-1','1.9','"\\t"','"abcdefghijklmnop"','new Number(3)','new String(">>")','null','{}','NaN','Infinity'])
        if k < 5: return 'log(show(JSON.stringify(%s, %s, %s)));' % (v, rep, sp)
        txt = r.choice(['{"a":1,"a":2}','{"__proto__":{"x":1}}','[1,2,[3,{"b":null}]]','"\\ud800\\u0000"',' 1e400 ','-0','{"1":1,"0":0,"b":2,"a":[]}','[1,]','{"a":01}','"\\x41"','\\ufeff1','{"a" : true , "c":-1.5E-3}','tru','"\\t"','[[[[1]]]]','{"constructor":1,"toString":2}','123456789012345678901234567890','{"2":1,"10":2,"-1":3,"4294967295":4,"4294967294":5}','[0.1,100,1e2,-0.0]',''])
        rev = r.choice(['','function (k, v) { log("rv:" + k); return v; }','function (k, v) { if (k === "0") { this[1] = 42; this.length = 1 } return v; }','function (k, v) { if (k === "a") delete this.b; return Array.isArray(v) ? undefined : v; }','function (k, v, c) { log(k + ":" + (c && c.source)); return v; }','function (k, v) { if (typeof v === "object" && v) { log(Object.keys(v).join()) } if (k==="0"||k==="a") Object.defineProperty(this, "c", {value: 1, configurable: false, enumerable:true}); return v }'])
        return 'log(show(JSON.parse(\'%s\'%s)));' % (txt.replace('\\','\\\\'), ', '+rev if rev else '')
    if k == 6:
        ops = []
        for _ in range(8):
            e = r.choice(['-0','0','NaN','1','"1"','o','1n','Symbol.for("a")','Symbol()','null','undefined','2','3'])
            ops.append(r.choice(['s.add(%s)' % e, 's.delete(%s)' % e, 's.has(%s)' % e, 'm.set(%s, %s)' % (e, val(r,2)), 'm.get(%s)' % e, 'm.delete(%s)' % e, 's.clear()', 's.size + m.size', 'w.set(%s, 1)' % e, 'ws.add(%s)' % e, 'w.has(%s)' % e, 'm.getOrInsert ? 0 : 0',
              's.union(t).size', 'show(s.union(t))', 'show(s.intersection(t))', 'show(s.difference(t))', 'show(s.symmetricDifference(t))', 's.isSubsetOf(t)', 's.isSupersetOf(t)', 's.isDisjointFrom(t)',
              '0', 'show(s.%s({size: %s, has(x) { log("has " + show(x)); s.add(3); return x !== 2; }, keys() { log("keys"); var i = 0; return {next() { log("next"); s.delete(i); return {done: i > 3, value: i++}; }, return() { log("ret"); return {}; }}; }}))' % (r.choice(['union','intersection','difference','symmetricDifference','isSubsetOf','isSupersetOf','isDisjointFrom']), r.choice(['0','1','2','5','Infinity','NaN','-1','V(3,"sz")'])),
              '(function(){ var n = 0; s.forEach(function (x) { if (n++ < 6) { s.delete(x); s.add(x); log(show(x)); } }); return n })()',
              '(function(){ var n = 0, o = []; for (var x of m) { o.push(show(x)); if (n++ == 0) { m.delete(x[0]); m.set("z", 1) } if (n == 2) { m.clear(); m.set("y", 2) } if (n > 5) break } return o.join() })()']))
        return 'var o = {}; var s = new Set([1,2,"1"]), m = new Map([[1,2],[o,3]]), w = new WeakMap(), ws = new WeakSet(), t = new Set([%s]);\n' % r.choice(['','1','1,"q",o','-0,NaN,3']) + ' '.join('try { log(show(%s)); } catch (e) { log("!" + en(e)); }' % o for o in ops) + ' log(show(s)); log(show(m));'
    if k == 7:
        c = r.choice(['Symbol(%s)' % val(r,2), 'Symbol.for(%s)' % val(r,2), 'Symbol.keyFor(%s)' % r.choice(['Symbol.for("a")','Symbol("a")','1','Symbol.iterator']), 'Symbol(%s).description' % r.choice(['','""','undefined','null','1']), 'String(Symbol(%s))' % r.choice(['','""','"d"']), '(function(){ var f = function(){}; var s = Symbol(%s); var o = {[s]: f, get [s + ""]() {} }; return 0 })()' % r.choice(['','"d"']),
           '({[Symbol(%s)]: function(){}}[Symbol.for("x")], Object.getOwnPropertySymbols({[Symbol(%s)](){}}).map(function(s){ return ({[s](){}})[s].name })) ' % (r.choice(['','""','"d"']), r.choice(['','""','"d"'])), 'Object(Symbol("w")).valueOf()', 'Symbol.prototype[Symbol.toPrimitive].call(%s)' % r.choice(['Symbol("t")','1','Object(Symbol.iterator)'])])
        return 'log(show(%s));' % c
    # Date
    def n(): return r.choice(['0','1','-1','11','12','13','28','31','32','59','60','99','100','1969','1970','2000','2024','275760','-271821','NaN','1e8','8.64e15','8.64e15+1','-8.64e15','Infinity','1.9','-1.9','V(5,"n")','undefined','2','3','10'])
    s = r.choice(['"2024-03-31T02:30:00"','"2024-10-27T02:30:00"','"2024-03-31"','"2024-03-31T00:00Z"','"+275760-09-13T00:00:00.000Z"','"-000000-01-01T00:00:00Z"','"2024-13-01"','"2024-02-30"','"2024-01-01T24:00:00"','"2024-01-01T12:34:56.789+05:30"','"Tue, 01 Jan 2030 10:00:00 GMT"','"Sun Mar 31 2024 02:30:00 GMT+0100"','"2024"','"2024-06"','"1900-01-01T00:00:00"','"1879-01-01T00:00:00"','"+010000-01-01T00:00:00Z"'])
    mk = r.choice(['new Date(%s)' % s, 'new Date(%s)' % n(), 'new Date(%s, %s)' % (n(), n()), 'new Date(%s, %s, %s, %s, %s, %s, %s)' % (r.choice(['2024','1900','1800','99','0']), n(), n(), n(), n(), n(), n()), 'new Date(Date.UTC(%s, %s, %s))' % (n(), n(), n()), 'new Date(Date.parse(%s))' % s, 'new Date(new Date(%s))' % n()])
    get = r.choice(['getTime','getFullYear','getMonth','getDate','getDay','getHours','getMinutes','getTimezoneOffset','getYear','toString','toDateString','toTimeString','toISOString','toUTCString','toJSON','valueOf','getUTCDay','getUTCHours','toGMTString'])
    st = r.choice(['setTime','setMilliseconds','setSeconds','setMinutes','setHours','setDate','setMonth','setFullYear','setYear','setUTCHours','setUTCMonth','setUTCFullYear','setUTCDate','setUTCMilliseconds'])
    g = 'd.%s()' % get
    if get in ('toString','toTimeString'): g = 'String(d.%s()).replace(/ \\(.*\\)/, "")' % get
    return 'var d = %s; try { log(show(d.getTime())); log(show(%s)); } catch (e) { log("!" + en(e)); } log(show(d.%s(%s))); log(show(d.getTime())); log(show(d[Symbol.toPrimitive](%s)).replace(/ \\(.*\\)/, ""))' % (mk, g, st, ', '.join(n() for _ in range(r.randrange(0,4))), r.choice(['"number"','"number"','"default"','"string"']))
def gen(r):
    return '\n'.join('try { (function(){ %s })(); } catch (e) { log("!" + en(e)); }' % one(r) for _ in range(3))
