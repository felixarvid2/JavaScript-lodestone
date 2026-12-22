# classes, generators, async ordering, destructuring, with/eval/arguments, tagged templates, assignment order, finally
def ex(r, d=0, names=('a','b','c')):
    k = r.randrange(24 if d < 3 else 6)
    n = r.choice(names)
    if k < 2: return r.choice(['0','1','2','"s"','null','undefined','true','10','-1'])
    if k < 4: return n
    if k == 4: return 'o.%s' % r.choice(['x','y','z','w'])
    if k == 5: return 'v(%s, "t%d")' % (r.choice(['1','"q"','null','o','[1,2]','undefined']), r.randrange(9))
    E = lambda: ex(r, d+1, names)
    if k == 6: return '(%s %s %s)' % (E(), r.choice(['+','-','*','/','%','**','==','===','<','>','<=','&','|','^','<<','>>','>>>','!=']) , E())
    if k == 7: return '(%s %s %s)' % (E(), r.choice(['&&','||','??']), E())
    if k == 8: return '(%s %s %s)' % (lv(r,d,names), r.choice(['=','+=','-=','*=','/=','%=','**=','&=','|=','^=','<<=','>>=','>>>=','&&=','||=','??=']), E())
    if k == 9: return r.choice(['%s(%s)','%s(%s)']) % (r.choice(['++','--']), lv(r,d,names)) if False else r.choice(['++%s','--%s','%s++','%s--']) % lv(r,d,names)
    if k == 10: return 'o?.%s?.[%s]' % (r.choice(['x','y','q','o']), E())
    if k == 11: return '%s?.(%s, ...%s)' % (r.choice(['f','o.m','o.nope','o?.m','(o.m)','(o?.m)','o?.["m"]','o.q?.r','null','a']), E(), r.choice(['[1,2]','"ab"','it()','[]','it(3)']))
    if k == 12: return '[%s, ...%s, , %s]' % (E(), r.choice(['it()','"xy"','[b]','it(0)']), E())
    if k == 13: return '({...%s, [%s]: %s, __proto__: %s})' % (r.choice(['o','null','"ab"','[1]','a']), E(), E(), r.choice(['null','o','1']))
    if k == 14: return '`x${%s}y${%s}`' % (E(), E())
    if k == 15: return r.choice(['tag`a${%s}b\\u{41}${%s}`','tag`\\unicode${%s}${%s}`','o.tag`${%s}${%s}c`','(o?.tag)`${%s}${%s}`','new (tag`x${%s}${%s}`.constructor)(1)']) % (E(), E())
    if k == 16: return '(%s ? %s : %s)' % (E(), E(), E())
    if k == 17: return '(%s, %s)' % (E(), E())
    if k == 18: return '%s(%s)' % (r.choice(['typeof ','-','+','!','~','void ']), E())
    if k == 19: return 'typeof %s' % r.choice(['zz', 'a', 'o.x', 'o?.q?.r'])
    if k == 20: return '(function(){ return arguments[%s] }).apply(o, [%s, %s])' % (r.choice(['0','1','2','"length"']), E(), E())
    if k == 21: return 'eval(%s)' % js(stmt(r, d+1, names))
    if k == 22: return 'delete %s' % r.choice(['o.x','o[a]','a','o?.y','zz','o?.q?.r', 'this.zz'])
    return '(%s in o)' % r.choice(['"x"', 'a', 'b'])
def js(s): return '"' + s.replace('\\','\\\\').replace('"','\\"').replace('\n','\\n') + '"'
def lv(r, d, names):
    return r.choice([r.choice(names), r.choice(names), 'o.x', 'o.y', 'o[a]', 'o[v("k", "key")]', 'P.q', 'P[b]', 'arguments[0]', 'g', 'o.ro', 'super_.z'])
def pat(r, d=0, bind=False):
    k = r.randrange(5 if d < 2 else 1)
    n = r.choice(['a','b','c','d']) if bind else r.choice(['a','b','c','d','o.x','P.q','o[v("k","pk")]'])
    dflt = ' = v(%s, "d%d")' % (r.choice(['1','[]','{}','undefined']), r.randrange(9)) if r.random()<.4 else ''
    if k == 0: return n + dflt
    if k in (1,2): return '[' + ', '.join(pat(r,d+1,bind) if r.random()<.85 else '' for _ in range(r.randrange(4))) + ('' if r.random()<.7 else ', ...%s' % r.choice(['a','c','[c, d]'] if bind else ['a','o.y','[c, d]'])) + ']' + dflt
    return '{' + ', '.join('%s: %s' % (r.choice(['x','y','0','[v("x","ck")]','[a]','"q"']), pat(r,d+1,bind)) for _ in range(r.randrange(3))) + ('' if r.random()<.6 else (', ' if 0 else '') ) + '}' + dflt
def src(r): return r.choice(['it()','it(0)','it(1)','it(5)','[1,[2,3],{x:4}]','{x: [1], y: undefined, q: it(2)}','"abc"','null','o','thr()','[undefined, null]','itbad()','{get x() { log("gx"); return it(2) }, y: 1}'])
def stmt(r, d, names):
    E = lambda: ex(r, d+1, names)
    S = lambda: stmt(r, d+1, names)
    k = r.randrange(16 if d < 3 else 4)
    if k < 4: return 'log(show(%s));' % ex(r, d, names)
    if k == 4: return 'if (%s) { %s } else { %s }' % (E(), S(), S())
    if k == 5: return 'try { %s %s } catch (%s) { log("c"); %s } finally { %s }' % (S(), r.choice(['','throw 1;','throw [1,2];','break L;','continue L;','return 7;','return o.x;']), r.choice(['e','a','[b, c]','{x: a}']), S(), r.choice(['log("f");', S(), 'break L;','return a;','log(a++);','continue L;']))
    if k == 6: return 'L%d: for (let i = 0, j = %s; i < 3; i++) { fs.push(() => i + "," + j); %s j = i; }' % (d, E(), S().replace('L;','L%d;' % d))
    if k == 7:
        w = r.randrange(6)
        p = pat(r, 0, w not in (0,2))
        if p.startswith('[') or p.startswith('{'): pass
        else: p = '[%s]' % p
        return (['(%s = %s);', '{ let %s = %s; }', 'try { (%s = %s); } catch (e) { log("!" + en(e)); }','for (var [k_, x_ = 0] of [[1, 2]]) { var %s = %s; }', '(function(%s) { log(show(arguments)); })(%s);','((%s) => 0)(%s);'])[w] % (p, src(r))
    if k == 8: return 'with (%s) { %s %s }' % (r.choice(['o','{a: 1, get b() { log("wb"); return 2; }}','wp','{[Symbol.unscopables]: {a: true}, a: 9, c: 3}','[1,2]','"str"']), S(), r.choice(['a = 5;','var c = 2;','b += 1;','c++;','fs.push(() => a);','f(a);','eval("var d = a");','delete a;', 'log(typeof a)']))
    if k == 9: return 'eval(%s); log(show(typeof ev));' % js(r.choice(['var ev = %s;','function ev() { return %s } ','{ function ev() { return %s } }','let ev = %s;','if (true) function ev() { return %s }','var ev; ev = %s;','"use strict"; var ev = %s;','for (var ev of [%s]) ;','switch (1) { case 1: function ev() { return %s } }','try { throw 1 } catch (ev) { var ev = %s }']) % E() + S())
    if k == 10: return 'for (const x of %s) { %s %s }' % (r.choice(['it()','it(4)','itbad()','gen()','new Set([1,2,3])','o.arr','m']), S(), r.choice(['break;','','if (x > 1) break;','throw new RangeError();','continue;','return x;','a = x;']))
    if k == 11: return 'switch (%s) { case %s: %s case 1: %s break; default: %s case %s: %s }' % (E(), E(), S(), S(), S(), E(), S())
    if k == 12: return '{ let a = 1; %s fs.push(() => a); %s }' % (S(), S())
    if k == 13: return '(function(x, y%s) { %s arguments[0] = 5; y = 6; log(show([x, y, arguments[0], arguments[1], arguments.length])); %s })(%s);' % (r.choice(['','','= 1',', ...z']), r.choice(['','"use strict";','x = 2;','var x;','function x(){}','var arguments = [1];','Object.defineProperty(arguments, "0", {value: 8, writable: false});','delete arguments[0]; arguments[0] = 3;','Object.freeze(arguments);','Object.defineProperty(arguments, 1, {get() { return 4 }});']), r.choice(['x = 9; log(show(arguments));','eval("x = 3"); log(arguments[0]);','log(show([...arguments]));','(() => { arguments[1] = 7 })(); log(y);']), r.choice(['1, 2','1','','a, b, c']))
    if k == 14: return 'log(show(cls%d()));' % r.randrange(1) if False else klass(r, d, names)
    return '%s;' % ex(r, d, names)
def klass(r, d, names):
    E = lambda: ex(r, d+1, ('a','b','c'))
    mem = []
    for i in range(r.randrange(1,7)):
        m = r.randrange(16)
        st = 'static ' if r.random()<.3 else ''
        if m == 0: mem.append('%s#p%d = %s;' % (st, i, E()))
        elif m == 1: mem.append('%sf%d = (log("field%d"), %s);' % (st, i, i, E()))
        elif m == 2: mem.append('%s[v("k%d", "ck%d")] = this;' % (st, i, i))
        elif m == 3: mem.append('%sm%d(%s) { return [%s, super.z, super.hi?.(), typeof new.target]; }' % (st, i, r.choice(['','x = 1','...y','[a, b] = [1, 2]']), E()))
        elif m == 4: mem.append('%sget x() { log("getx"); return super.x; } %sset x(q) { super.x = q; }' % (st, st))
        elif m == 5: mem.append('static { log("sb"); %s }' % stmt(r, d+1, names).replace('return ','').replace('break L;','').replace('continue L;',''))
        elif m == 6: mem.append('%s#m%d() { return this; } %sq%d() { return this.#m%d?.(); }' % (st, i, st, i, i))
        elif m == 7: mem.append('%sget #g%d() { return %s; } %sset #g%d(q) { log("set#g"); } %sr%d(x) { this.#g%d += 1; this.#g%d ||= 2; this.#g%d &&= 3; return this.#g%d++; }' % (st,i,E(),st,i,st,i,i,i,i,i))
        elif m == 8: mem.append('%s#v%d = 1; %ss%d(x = this) { this.#v%d += 1; return [#v%d in x, x.#v%d, ++x.#v%d, x?.#v%d]; }' % (st,i,st,i,i,i,i,i,i))
        elif m == 9: mem.append('%s*[Symbol.iterator]() { yield* this.arr ?? [1]; super.z = 2; return 3; }' % st)
        elif m == 10: mem.append('%sasync am%d() { await null; return super.x; }' % (st, i))
        elif m == 11: mem.append('%so%d() { super.y = %s; super[v("sk","sk")] += 1; delete this.y; return [this.y, super.x++, ++super.y]; }' % (st, i, E()))
        elif m == 12: mem.append('%s#a%d = () => [this, new.target, arguments_];' % (st,i))
        elif m == 13: mem.append('%se%d = eval("new.target"); %sh%d = eval("super.x");' % (st,i,st,i))
        elif m == 14: mem.append('%saccessor_%d = function () {}; %s[Symbol.toPrimitive]() { return 4; }' % (st,i,st))
        else: mem.append('%sname = "n%d";' % (st, i) if st else 'n%d;' % i)
    base = r.choice(['','extends B','extends B','extends Ret','extends null','extends (log("heritage"), B)','extends Array','extends Map','extends Promise','extends Function','extends Proxy_'])
    ctor = r.choice(['', '', 'constructor() { super(1, 2); log("after"); }', 'constructor(...a) { try { this.x = 1 } catch (e) { log("!" + en(e)) } super(...a); }', 'constructor() { super(); return {o: 1}; }', 'constructor() { super(); return 1; }', 'constructor() { return {}; }', 'constructor() { super(); super(); }', 'constructor() { const f = () => super(); f(); log(typeof this); }', 'constructor() { try { super(); return undefined } finally { log("fin") } }', 'constructor() { eval("super()"); }', 'constructor() { super(); return this.#zz; } #zz = 5;', 'constructor() { if (a) { super() } }'])
    if base == '' or base == 'extends null': ctor = r.choice(['','constructor() { this.x = 1; log(new.target.name) }','constructor() { return {r: 1} }','constructor(a = this) { return 1 }'])
    use = r.choice(['var i = new C(); log(show(i));', 'var i = new C(); var j = new C(); log(show(Object.getOwnPropertyNames(C.prototype)));', 'log(C.name + C.length); new C();', 'C();', 'var i = Reflect.construct(C, [1], function Q(){}); log(show(i)); log(i instanceof C)', 'class D extends C { z9 = log("D"); } var i = new D(); log(show(i))'])
    use += ''.join(' try { log(show(i.%s%s)); } catch (e) { log("!" + en(e)); }' % (p, q) for p, q in [(r.choice(['m0','m1','m2','q1','r2','s3','o1','e2','h2','x','f1','n1']), r.choice(['()','(i)','',' ','({})','(C)']) ) for _ in range(3)])
    use += ''.join(' try { log(show(C.%s%s)); } catch (e) { log("!" + en(e)); }' % (p, q) for p, q in [(r.choice(['m0','q1','r2','s3','o1','x','f1','name','f0']), r.choice(['()','(C)','','({})'])) for _ in range(2)])
    return 'try { class C %s { %s %s } %s } catch (e) { log("!" + en(e)); }' % (base, ctor, ' '.join(mem), use)
PRE = r'''
Object.assign(globalThis, {log, show, en, mk});
function mk() { return {x: 1, y: [1,2], o: {p: 1}, arr: [3,4], ro: 1, m: function (...a) { log("m" + (this && this.x) + ":" + show(a)); return this; }, tag(s, ...v) { log("tag " + show(s) + show(s.raw) + show(v)); return this; }, get z() { log("gz"); return 5; }, set z(q) { log("sz " + show(q)); }}; }
'''
HEAD = '''var a = 1, b = "2", c = [3], d = 4, g = 0, o = mk(), fs = [], super_ = o, arguments_ = 0;
function v(x, n) { log(n); return x; }
function tag(s, ...v) { log("tag " + show(s) + show(s.raw) + show(v)); return s; }
function f(...z) { log("f " + show(z)); return z.length; }
function it(n = 2) { var i = 0; return { [Symbol.iterator]() { log("iter"); return this; }, next() { log("next" + i); return {get done() { return i >= n; }, get value() { log("val"); return i++; }}; }, return() { log("return"); return {done: true}; } }; }
function itbad() { var i = 0; return { [Symbol.iterator]() { return this; }, next() { if (i++ > 1) throw new URIError(); return {done: false, value: i}; }, return() { log("ret-bad"); return 1; } }; }
function thr() { return {[Symbol.iterator]() { throw new EvalError(); }}; }
function* gen() { try { yield 1; yield 2; yield 3; } finally { log("genfin"); } }
var m = new Map([[1,2],[3,4]]);
var P = new Proxy({q: 1}, {get(t,k){ log("Pget " + String(k)); return t[k]; }, set(t,k,v){ log("Pset " + String(k) + " " + show(v)); t[k]=v; return true; }, has(t,k){ log("Phas " + String(k)); return k in t; }});
var wp = new Proxy({a: 1, c: 2}, {has(t,k){ log("has " + String(k)); return k in t; }, get(t,k,r){ log("get " + String(k)); return Reflect.get(t,k,r); }, set(t,k,v,r){ log("set " + String(k)); return Reflect.set(t,k,v,r); }, getOwnPropertyDescriptor(t,k){ log("gopd " + String(k)); return Reflect.getOwnPropertyDescriptor(t,k); }, defineProperty(t,k,d){ log("dp " + String(k)); return Reflect.defineProperty(t,k,d); }});
class B { constructor(...a) { this.args = a.length; log("B " + (new.target && new.target.name)); } get x() { log("Bx " + typeof this); return 10; } hi() { return "hi"; } static get x() { return 20; } static hi() { return "shi"; } }
class Ret { constructor() { return mk(); } }
var Proxy_ = new Proxy(B, {construct(t, a, n) { log("construct"); return Reflect.construct(t, a, n); }, get(t, k, r) { log("Bget " + String(k)); return Reflect.get(t, k, r); }});
'''
def gen(r):
    body = []
    for _ in range(r.randrange(2,6)):
        s = stmt(r, 0, ('a','b','c'))
        body.append('try { L: do { %s } while (0); } catch (e) { log("!" + en(e)); }' % s.replace('for (let i', 'for (let i'))
    return HEAD + '\n'.join(body) + '\nlog(show([a, b, c, d, g])); log(show(o)); log(show(fs.map(f => f())));'
def wrap(seed, c):
    return 'try { run(%d, Function(%s)); } catch (e) { print("%d parse " + en(e)); }' % (seed, js(c), seed)

def norm(out):
    # V8 does not repeat HasProperty in GetBindingValue of a `with` object
    import re
    return re.sub(r"has (a|b|c|g|o|f|eval|log|show) ", "", out)
