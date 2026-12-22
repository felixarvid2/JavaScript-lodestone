# deep.py QJS : very deep nesting of every bracket, operator, regex and JSON
# form, long native chains and huge lengths. Only a crash, a panic or a run past
# 20 s is printed; the loops over 2**32 indices are expected to time out.
import sys, os, subprocess, json, tempfile
OUT = tempfile.mkdtemp(prefix='fuzz-')
QJS = sys.argv[1]
def rep(open_, mid, close, n): return open_ * n + mid + close * n
forms = {}
for name, (o, m, c) in {
 'paren':('(','1',')'), 'array':('[','1',']'), 'object':('({a:','1','})'), 'block':('{','1','}'), 'fn':('(function(){return ','1','})()'),
 'arrow':('x=>','1',''), 'arrowp':('(a=',"1",')=>1'), 'ternary':('1?','2',':3'), 'ternary2':('1?2:','3',''), 'unary':('!','1',''), 'neg':('- ','1',''), 'typeof':('typeof ','1',''),
 'assign':('a=','1',''), 'compound':('a+=','1',''), 'pow':('2**','1',''), 'plus':('1+','1',''), 'and':('a&&','1',''), 'nullish':('a??','1',''), 'comma':('1,','1',''),
 'member':('','a','.b'), 'index':('a[','1',']'), 'call':('f(','1',')'), 'callchain':('','f','()'), 'optchain':('','a','?.b'), 'new':('new ','f',''), 'newp':('new f(','1',')'),
 'template':('`${','1','}`'), 'tagged':('f`${','1','}`'), 'taggedchain':('','f','``'), 'if':('if(1)','1;',''), 'ifelse':('if(1);else ','1;',''), 'for':('for(;0;)','1;',''), 'label':('','1;',''),
 'try':('try{','1','}finally{}'), 'catch':('try{}catch(e){','1','}'), 'switch':('switch(1){case 1:','1','}'), 'class':('(class{m(){','1','}})'), 'classext':('class A extends (','B','){}'),
 'classfield':('(class{x=','1','})'), 'staticblock':('class A{static{','1','}}'), 'spread':('[...','[]',']'), 'ospread':('({...','{}','})'), 'destr':('var [','a',']=[]'), 'odestr':('var {a:','b','}={}'),
 'adestr':('[','a',']=[]'), 'param':('(function([','a',']){})'), 'arrowdestr':('(','a',')'), 'await':('await ','1',''), 'yield':('yield ','1',''),
 'with':('with({})','1;',''), 'do':('do ','1;','while(0)'), 'while':('while(0)','1;',''), 'void':('void ','1',''), 'delete':('delete ','a',''), 'inc':('++a+','1',''), 'eq':('a==','1',''), 'in':('1 in ','{}',''), 'instanceof':('1 instanceof ','f',''),
 'seqparen':('(1,','1',')'), 'async':('async()=>{await ','1','}'), 'gen':('function*g(){yield ','1','}'), 'fnexpr':('function f(){','1','}'), 'objm':('({m(){','1','}})'), 'getter':('({get a(){','1','}})'),
}.items():
    for n in (500, 5000, 100000):
        forms['%s-%d' % (name, n)] = rep(o, m, c, n)
for name,(o,m,c) in {'group':('(','a',')'),'ncg':('(?:','a',')'),'named':('(?<a%d>','a',')'),'look':('(?=','a',')'),'lookb':('(?<=','a',')'),'neglook':('(?!','a',')'),'star':('(?:','a',')*'),'plus':('(','a',')+'),'lazy':('(','a',')*?'),'quant':('(?:','a','){2}'),'alt':('a|','a',''),'class':('[','a',']'),'vclass':('[[','a',']]')}.items():
    for n in (500, 5000, 50000):
        body = ''.join(o % i for i in range(n)) + m + c * n if '%d' in o else rep(o, m, c, n)
        for fl in ('', 'u', 'v'):
            forms['re%s%s-%d' % (name, fl, n)] = 'try { var r = new RegExp(%s, "%s"); print(r.test("aaaaaaaaab")) } catch (e) { print(e.name) }' % (json.dumps(body), fl)
for name, (o, m, c) in {'arr':('[','1',']'), 'obj':('{"a":','1','}')}.items():
    for n in (500, 5000, 200000):
        s = json.dumps(rep(o, m, c, n))
        forms['json-%s-%d' % (name, n)] = 'try { var v = JSON.parse(%s); try { JSON.stringify(v) } catch (e) { print(e.name) } try { JSON.parse(%s, (k, v) => v) } catch (e) { print(e.name) } try { String(v); structured = v.toString() } catch (e) { print(e.name) } } catch (e) { print(e.name) }' % (s, s)
forms.update({
 'eval-deep': 'try { eval("(".repeat(1e6) + 1) } catch (e) { print(e.name) }',
 'fn-deep': 'try { Function("[".repeat(1e6)) } catch (e) { print(e.name) }',
 'bound': 'var f = function(){}; for (var i = 0; i < 1e6; i++) f = f.bind(null); try { f(); new f(); print(f instanceof f) } catch (e) { print(e.name) }',
 'proxychain': 'var p = function(){}; for (var i = 0; i < 1e6; i++) p = new Proxy(p, {}); try { p() } catch (e) { print(e.name) } try { new p() } catch (e) { print(e.name) } try { p.x; p.x = 1 } catch (e) { print(e.name) } try { Object.keys(p); "x" in p; delete p.x; Object.getPrototypeOf(p); Object.isExtensible(p); Object.preventExtensions(p); Object.defineProperty(p, "y", {value:1}); Array.isArray(p); typeof p; Object.prototype.toString.call(p) } catch (e) { print(e.name) }',
 'protochain': 'var o = {}; for (var i = 0; i < 1e6; i++) o = Object.create(o); try { o.x; o.x = 1; "y" in o; for (var k in o); } catch (e) { print(e.name) }',
 'nestedarr': 'var a = []; for (var i = 0; i < 1e6; i++) a = [a]; try { String(a) } catch (e) { print(e.name) } try { a.flat(Infinity) } catch (e) { print(e.name) } try { JSON.stringify(a) } catch (e) { print(e.name) }',
 'nestederr': 'var e; for (var i = 0; i < 1e5; i++) e = new AggregateError([e], "x", {cause: e}); print(String(e)); throw e',
 'nestedpromise': 'var p = Promise.resolve(1); for (var i = 0; i < 1e5; i++) p = {then: (function(q){ return function(f, j){ Promise.resolve(q).then(f, j) } })(p)}; Promise.resolve(p).then(print)',
 'thenself': 'var p = Promise.resolve(); for (var i = 0; i < 1e5; i++) p = p.then(()=>{}); p.then(()=>print("ok"))',
 'iterchain': 'var it = [1][Symbol.iterator](); for (var i = 0; i < 1e5; i++) it = it.map(x=>x); try { print(it.next().value) } catch (e) { print(e.name) } var it2 = [1].values(); for (var i = 0; i < 1e5; i++) it2 = Iterator.from({next: it2.next.bind(it2)}).filter(x=>1); try { it2.return() } catch (e) { print(e.name) }',
 'yieldstar': 'function* g(n) { if (n) yield* g(n-1); else yield 1 } try { print(g(1e6).next().value) } catch (e) { print(e.name) }',
 'getset': 'var o = {get a() { return this.a }, set b(v) { this.b = v }, toString() { return this + "" }, valueOf() { return +this }, toJSON() { return JSON.stringify(this) }}; for (var f of [()=>o.a, ()=>o.b = 1, ()=>""+o, ()=>+o, ()=>JSON.stringify(o), ()=>[o].join(), ()=>[o,o].sort(), ()=>String(o), ()=>`${o}`, ()=>o==1, ()=>o<2, ()=>o in o, ()=>({})[o]]) { try { f() } catch (e) { print(e.name) } }',
 'callbacks': 'function r1() { [1,2].sort(r1) } function r2() { "a".replace("a", r2) } function r3() { "a".replace(/a/g, r3) } function r4() { JSON.parse("[1]", r4) } function r5() { JSON.stringify({a:1}, r5) } function r6() { [1].map(r6) } function r7() { [[1]].flatMap(r7) } function r8() { [1,2].reduce(r8) } function r9() { new Proxy({}, {get: r9}).x } function r10() { new Proxy({}, {has: r10}), "x" in new Proxy({}, {has: r10}) } function r11() { Array.from([1], r11) } function r12() { new Promise(r12) } function r13() { "x"[Symbol.iterator]; new Set({[Symbol.iterator]: r13}) } function r14() { RegExp.prototype[Symbol.split].call({constructor: r14, flags: ""}, "a") } function r15() { Reflect.apply(r15, null, []) } function r16() { r16.call(...[]) } function r17() { eval("r17()") } function r18() { Function("return this")(); new r18 } function r19() { Object.defineProperty(r19, "x", {get: r19, configurable: true}); r19.x } function r20() { r20`a` } function r21() { var [a = r21()] = [] } function r22() { with({}) r22() } function r23() { [1].forEach(x => new Proxy(r23, {apply(t) { t() }})()) } function r24() { Symbol.hasInstance; ({}) instanceof {[Symbol.hasInstance]: r24} } function r25() { String({ toString: r25 }) } function r26() { Array.prototype.concat.call({[Symbol.isConcatSpreadable]: true, get length() { r26() }}) } function r27() { [..."a"].toSorted.call([2,1], r27) } function r28() { new Intl.Collator } function r29() { class A { static [Symbol.species] = r29 }; var a = []; a.constructor = {[Symbol.species]: r29}; a.map(x=>x); a.push(1); a.filter(r29) } for (var i = 1; i < 30; i++) { try { eval("r" + i)() } catch (e) { print(i + " " + e.name) } }',
 'strrepeat': 'for (var f of [()=>"a".repeat(2**30), ()=>"a".repeat(2**28).repeat(16), ()=>"a".padEnd(2**31), ()=>{var s="ab"; for(;;) s+=s}, ()=>{var s="ab"; for(;;) s=`${s}${s}`}, ()=>Array(2**31).join("abc"), ()=>"a".repeat(1e8).replaceAll("a", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), ()=>JSON.stringify(Array(2**31)), ()=>"ß".repeat(2**28).toUpperCase(), ()=>"ﬃ".repeat(2**27).normalize("NFKD"), ()=>encodeURIComponent("€".repeat(2**28)), ()=>escape("€".repeat(2**28)), ()=>String.raw({raw: {length: 2**53}}), ()=>String.fromCharCode.apply(null, {length: 2**31}), ()=>(1n << (1n<<40n)), ()=>(2n ** 100000000n), ()=>{var b=3n; for(;;) b*=b}, ()=>BigInt("9".repeat(2e6)).toString(), ()=>new ArrayBuffer(2**40), ()=>new Array(2**32-1).fill(0), ()=>[...Array(2**28)], ()=>Array.from({length: 2**32}), ()=>new Uint8Array(2**34), ()=>Reflect.apply(Math.max, null, {length: 1e8})]) { try { var v = f(); print("len " + (v && v.length)) } catch (e) { print(e.name || e) } }',
 'sparse': 'var a = []; a.length = 2**32-1; a[2**32-2] = 1; var o = {length: 2**53-1, 0: 1}; for (var f of [()=>a.indexOf(1), ()=>a.lastIndexOf(2), ()=>a.includes(2), ()=>a.join(""), ()=>a.reverse(), ()=>a.sort(), ()=>a.slice(-2), ()=>a.splice(0, 1), ()=>a.shift(), ()=>a.unshift(1), ()=>a.concat(a), ()=>a.toString(), ()=>a.flat(), ()=>a.copyWithin(0, 1), ()=>a.forEach(x=>x), ()=>a.reduceRight((p,x)=>x), ()=>Array.prototype.includes.call(o, 2), ()=>Array.prototype.indexOf.call(o, 2), ()=>Array.prototype.reverse.call(o), ()=>Array.prototype.shift.call(o), ()=>Array.prototype.fill.call(o, 1), ()=>Array.prototype.toSorted.call(o), ()=>Array.prototype.toReversed.call(o), ()=>Array.prototype.splice.call(o, 0, 0, 1), ()=>Array.prototype.join.call(o), ()=>JSON.stringify(a), ()=>Object.keys(a).length, ()=>a.find(x=>x), ()=>a.findLastIndex(x=>x===1), ()=>Math.max(...a)]) { try { f(); print("ok") } catch (e) { print(e.name) } }',
})
bad = 0
names = sorted(forms)
for name in names:
    src = forms[name]
    open(OUT + '/deep.js', 'w').write(src)
    cap = ['--heap-cap-mib', '256']
    mod = ['-m'] if name.startswith(('await-', 'async-')) and False else []
    try:
        x = subprocess.run([QJS] + cap + mod + [OUT + '/deep.js'], capture_output=True, timeout=20)
    except subprocess.TimeoutExpired:
        print(name, 'TIMEOUT', flush=True); continue
    if x.returncode < 0 or x.returncode == 101 or b'panicked' in x.stderr:
        print(name, x.returncode, x.stderr[-200:], flush=True)
print('done', len(names))
