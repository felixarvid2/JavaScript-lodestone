# programs whose bodies run through direct eval, indirect eval, Function() and `with`,
# with closures over let/const/class declared in the evaluated code
import json
NAMES = ['a','b','c','f','g','K','x','y']
def expr(r, d):
    n = r.choice(NAMES)
    k = r.randrange(16 if d < 3 else 4)
    if k == 0: return str(r.randrange(9))
    if k in (1,2,3): return n
    if k == 4: return '(() => %s)' % expr(r,d+1)
    if k == 5: return '(function () { return %s; })' % expr(r,d+1)
    if k == 6: return '(typeof %s)' % n
    if k == 7: return '(%s = %s)' % (n, expr(r,d+1))
    if k == 8: return '(%s += %s)' % (n, expr(r,d+1))
    if k == 9: return '(%s)++' % n
    if k == 10: return 'T(() => %s(%s))' % (n, expr(r,d+1))
    if k == 11: return 'eval(%s)' % json.dumps(src(r,d+1))
    if k == 12: return '(0, eval)(%s)' % json.dumps(src(r,d+1))
    if k == 13: return 'Function(%s)()' % json.dumps(src(r,d+1) if r.random()<.5 else 'return ' + expr(r,d+1))
    if k == 14: return 'T(() => delete %s)' % n
    return 'T(() => new %s)' % n
def stmt(r, d):
    n = r.choice(NAMES)
    k = r.randrange(20 if d < 3 else 6)
    if k == 0: return 'let %s = %s;' % (n, expr(r,d+1))
    if k == 1: return 'const %s = %s;' % (n, expr(r,d+1))
    if k == 2: return 'var %s = %s;' % (n, expr(r,d+1))
    if k == 3: return 'L(T(() => %s));' % expr(r,d+1)
    if k == 4: return 'keep.push(() => %s);' % expr(r,d+1)
    if k == 5: return '%s;' % expr(r,d+1)
    if k == 6: return 'function %s() { %s return %s; }' % (n, stmts(r,d+1), expr(r,d+1))
    if k == 7: return 'class %s { static m() { return %s; } n() { return %s; } }' % (n, expr(r,d+1), expr(r,d+1))
    if k == 8: return '{ %s }' % stmts(r,d+1)
    if k == 9: return 'with (%s) { %s }' % (r.choice(['{a: 1, f() { return "wf" }}','o','{x: 2, [Symbol.unscopables]: {x: true}}','new Proxy({b: 3}, {has(t, k) { L("has " + String(k)); return k in t }})']), stmts(r,d+1))
    if k == 10: return 'for (let %s = 0; %s < 2; %s++) { %s }' % (n,n,n, stmts(r,d+1))
    if k == 11: return 'if (%s) function %s() { return "annexB" } else { %s }' % (r.choice(['true','false']), n, stmts(r,d+1))
    if k == 12: return 'try { %s } catch (%s) { %s }' % (stmts(r,d+1), r.choice([n,'{message: %s}' % n, '[%s]' % n]), stmts(r,d+1))
    if k == 13: return 'switch (%s) { case 0: %s default: %s }' % (r.randrange(2), stmts(r,d+1), stmts(r,d+1))
    if k == 14: return 'eval(%s);' % json.dumps(src(r,d+1))
    if k == 15: return '(0, eval)(%s);' % json.dumps(src(r,d+1))
    if k == 16: return 'L(T(Function(%s)));' % json.dumps(src(r,d+1))
    if k == 17: return 'for (const %s of [1, 2]) { keep.push(() => %s); %s }' % (n, expr(r,d+1), stmts(r,d+1))
    if k == 18: return 'label: { %s break label; }' % stmts(r,d+1)
    return '(function (p = eval(%s)) { %s })();' % (json.dumps(src(r,d+1)), stmts(r,d+1))
def stmts(r, d):
    return ' '.join(stmt(r,d) for _ in range(r.randrange(1, 4 if d < 2 else 3)))
def src(r, d):
    return ('"use strict"; ' if r.random() < .07 else '') + stmts(r, d) + (' ' + expr(r, d) + ';' if r.random() < .5 else '')
def body(r):
    b = src(r, 0)
    form = r.randrange(9)
    if form == 0: return 'return eval(%s);' % json.dumps(b)
    if form == 1: return 'return (0, eval)(%s);' % json.dumps(b)
    if form == 2: return 'return Function("o", "keep", %s)(o, keep);' % json.dumps(b)
    if form == 3: return 'with (o) { eval(%s); }' % json.dumps(b)
    if form == 4: return 'return (function () { %s eval(%s); return eval(%s); })();' % (stmt(r,2), json.dumps(b), json.dumps(src(r,1)))
    if form == 5: return 'with (o) { %s }' % b
    if form == 6: return 'return (() => eval(%s))();' % json.dumps(b)
    if form == 7: return 'return (function* () { eval(%s); yield 1; eval(%s); })().next();' % (json.dumps(b), json.dumps(src(r,1)))
    return 'let z = 1; { %s eval(%s); } return eval(%s);' % (stmt(r,2), json.dumps(b), json.dumps(src(r,1)))
def gen(r):
    return body(r)
def wrap(seed, c):
    return 'CASES.push([%d, %s]);' % (seed, json.dumps(c))
PRE = 'var CASES = [];\n'
# every case in its own realm-like state: the globals it adds are removed again
POST = r'''
var BASE = new Set(Object.getOwnPropertyNames(globalThis).concat(['BASE', 'i', 'keep', 'o', 'L', 'T', 'OUT', 'depth']));
var OUT, depth;
globalThis.L = function (v) { if (OUT.length < 60) OUT.push(typeof v === 'string' ? v : show(v)); };
globalThis.T = function (f) { if (depth > 3) return 'deep'; depth++; try { var v = f(); return typeof v === 'function' ? 'fn' : show(v); } catch (e) { return en(e); } finally { depth--; } };
for (var i = 0; i < CASES.length; i++) {
  OUT = []; depth = 0; globalThis.keep = []; globalThis.o = {a: 10, y: 20};
  var r;
  try { r = show(Function(CASES[i][1])()); } catch (e) { r = 'throw ' + en(e); }
  for (var j = 0; j < keep.length && j < 12; j++) L(T(keep[j]));
  print(CASES[i][0] + ' ' + r + ' ' + OUT.join(' '));
  for (var k of Object.getOwnPropertyNames(globalThis)) if (!BASE.has(k)) { try { if (!delete globalThis[k]) globalThis[k] = undefined; } catch (e) {} }
}
'''
