# interleaving of async functions, generators, async generators and promise jobs
def thenable(r): return r.choice(['1','"v"','Promise.resolve(2)','Promise.reject("r")','{then(f) { log("then-call"); f(3); }}','{get then() { log("get-then"); return undefined; }}','{then(f, j) { log("tj"); j(4); f(5) }}','P0','new Promise(r => r(Promise.resolve(6)))','thr()','af0()','ag0().next()', 'sub(7)', 'new Thenable()','{get then() { log("gt-throw"); throw "g" }}'])
def body(r, d, kind):
    out = []
    for _ in range(r.randrange(1,5)):
        k = r.randrange(12 if d < 2 else 4)
        tag = 'L("%d")' % r.randrange(1000)
        if k == 0: out.append(tag + ';')
        elif k == 1 and kind != 'gen': out.append('L(show(await %s));' % thenable(r))
        elif k == 2 and kind != 'async': out.append('L(show(yield %s));' % thenable(r))
        elif k == 3: out.append(r.choice(['return %s;' % thenable(r), 'throw "t%d";' % r.randrange(9), tag+';']))
        elif k == 4: out.append('try { %s } %s finally { %s }' % (body(r,d+1,kind), r.choice(['','catch (e) { L("c" + e); }']), r.choice([body(r,d+1,kind), 'L("f");', 'return 9;'])))
        elif k == 5 and kind != 'async': out.append('L(show(yield* %s));' % r.choice(['[1,2]','g0()','ag0()' if kind=='agen' else '"ab"','it(%d)' % r.randrange(3), '[Promise.resolve(8), Promise.reject("rr")]','ait()' if kind=='agen' else 'it(1)']))
        elif k == 6 and kind != 'gen': out.append('for await (const x of %s) { L("x" + show(x)); %s }' % (r.choice(['[1, Promise.resolve(2)]','ag0()','g0()','ait()','[Promise.reject("fa")]','it(2)','[{then(f){ L("th"); f(1) }}]']), r.choice(['','break;','continue;','return 1;','throw "q";', 'await 0;'])))
        elif k == 7: out.append('for (let i = 0; i < 2; i++) { %s }' % body(r,d+1,kind))
        elif k == 8 and kind != 'gen': out.append('{ await using_%d(); }' % r.randrange(2) if False else 'L(show(await Promise.%s([%s, %s])));' % (r.choice(['all','race','any','allSettled']), thenable(r), thenable(r)))
        elif k == 9 and kind == 'agen': out.append('await using d%d = { async [Symbol.asyncDispose]() { L("disp") } };' % r.randrange(10000) if False else 'L(show(await ag0().return(%s)));' % thenable(r))
        elif k == 10: out.append('Promise.resolve(%s).then(v => L("t" + show(v)), e => L("e" + show(e)));' % thenable(r))
        else: out.append(tag + ';')
    return ' '.join(out)
def fn(r, i):
    kind = r.choice(['async','async','gen','agen'])
    head = {'async': 'async function', 'gen': 'function*', 'agen': 'async function*'}[kind]
    form = head + ' F%d() { %s }' % (i, body(r, 0, kind))
    return kind, form
def drive(r, i, kind):
    if kind == 'async':
        return 'F%d().then(v => L("F%d ok " + show(v)), e => L("F%d no " + show(e)));' % (i,i,i)
    calls = []
    for _ in range(r.randrange(1,6)):
        m = r.choice(['next','next','next','return','throw'])
        arg = thenable(r) if r.random()<.4 else '%d' % r.randrange(9)
        if kind == 'agen': calls.append('x%d.%s(%s).then(v => L("F%d %s " + show(v)), e => L("F%d %s! " + show(e)));' % (i,m,arg,i,m,i,m))
        else: calls.append('try { L("F%d %s " + show(x%d.%s(%s))); } catch (e) { L("F%d %s! " + show(e)); }' % (i,m,i,m,arg,i,m))
    return 'var x%d = F%d(); ' % (i,i) + ' '.join(calls)
HELP = r'''
var out = [];
function L(s) { if (out.length < 300) out.push(s); }
var P0 = Promise.resolve("p0");
function thr() { throw "thr"; }
function* g0() { try { yield 1; yield 2; } finally { L("g0fin"); } return 3; }
async function* ag0() { try { yield 1; yield Promise.resolve(2); } finally { L("ag0fin"); } }
async function af0() { L("af0"); return 1; }
function it(n) { var i = 0; return { [Symbol.iterator]() { return this; }, next() { L("next" + i); return {done: i++ >= n, value: i}; }, return() { L("ret"); return {done: true}; } }; }
function ait() { var i = 0; return { [Symbol.asyncIterator]() { return this; }, next() { L("anext" + i); return Promise.resolve({done: i++ >= 2, value: i}); }, return() { L("aret"); return Promise.resolve({done: true}); } }; }
class Sub extends Promise {}
function sub(v) { return Sub.resolve(v); }
class Thenable { then(f) { L("Th.then"); f("th"); } }
var log = L;
'''
import json
def gen(r):
    fns = [fn(r, i) for i in range(r.randrange(2,5))]
    src = HELP + '\n'.join(f for k, f in fns) + '\n' + '\n'.join(drive(r, i, k) for i, (k, f) in enumerate(fns))
    src += '\nvar tick = 0; (function t() { if (++tick < 60) Promise.resolve().then(() => { L("-" + tick); t(); }); else print(SEED + " " + out.join(" ")); })();'
    return src
def wrap(seed, c):
    return 'CASES.push([%d, %s]);' % (seed, json.dumps(c))
PRE = 'Object.assign(globalThis, {show, en}); var CASES = []; if (typeof process !== "undefined") process.on("unhandledRejection", () => {});\n'
POST = r'''
// one case at a time, each with its own globals
(function step(i) {
  if (i >= CASES.length) return;
  var seed = CASES[i][0];
  try { Function("SEED", CASES[i][1])(seed); } catch (e) { print(seed + " parse " + en(e)); }
  var n = 0; (function w() { if (++n < 150) Promise.resolve().then(w); else step(i + 1); })();
})(0);
'''
