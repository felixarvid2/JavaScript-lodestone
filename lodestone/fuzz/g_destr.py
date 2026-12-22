# array/object literals against assignment patterns, which the parser tells apart by guessing
import json
def target(r, d):
    return r.choice(['a','b','o.x','o["y"]','o[a]','f().x','f(1)["y"]','o[f(), "z"]','o[1+1]','o[`t`]','o[-1]','o[typeof a]','this.q','(o).x','new F().p','[1,2][0]','({k:1}).k','"str".z','1..toString().w','`tpl`.v','/re/.lastIndex','o[/x/.source]','f`tag`.u','(a, o).x','(0 ? a : o).x','o?.x','(function(){ return o })().x','(() => o)().x','o[function(){}]','o.if','o.class','o[class {}]','o[a++]','o[a = 1]','(a)','o[[1][0]]','o[{a:0}.a]','import.meta','new.target.x','async()','yield','await','eval','arguments','let'])
def value(r, d):
    return r.choice(['1','"s"','a','f()','x => x','(a, b)','function(){}','1 + 1','a ? b : 0','`t`','/r/','new F()','-1','!a','class {}','async () => 0','o.x','a = 2','a += 1','...a','a && b','a ?? 1','typeof a','void 0','a++','++a','a, b','[1]','{a: 1}','/[\\]}]/g','"]" + "}"','`}${"]"}`'])
def key(r):
    return r.choice(['a','b','"c"','1','1.5','0x2','[a]','[f()]','["x"]','[1+1]','[`q`]','if','class','new','yield','await','#p','__proto__','get','set','static','async','1n','-1'])
def node(r, d):
    k = r.randrange(3 if d < 3 else 1)
    if k == 0:
        return r.choice([target(r, d), target(r, d), value(r, d), ''])
    n = r.randrange(0, 4)
    if k == 1:
        items = []
        for _ in range(n):
            it = node(r, d+1)
            if r.random() < .15: it += ' = ' + value(r, d)
            if r.random() < .12: it = '...' + it
            items.append(it)
        return '[' + ', '.join(items) + (',' if r.random() < .1 else '') + ']'
    items = []
    for _ in range(n):
        x = r.randrange(10)
        if x == 0: it = r.choice(['a','b','eval','yield','await','let','if'])
        elif x == 1: it = r.choice(['a','b']) + ' = ' + value(r, d)
        elif x == 2: it = '...' + target(r, d)
        elif x == 3: it = r.choice(['m(){}','get g(){return 1}','async m(){}','*g(){}','[a](){}','"s"(){}','1(){}'])
        else:
            it = key(r) + ': ' + node(r, d+1)
            if r.random() < .15: it += ' = ' + value(r, d)
        items.append(it)
    return '{' + ', '.join(items) + (',' if r.random() < .1 else '') + '}'
def stmt(r):
    lhs = node(r, 0)
    while lhs[:1] not in '[{': lhs = node(r, 0)
    for _ in range(r.choice([0,0,0,0,1,3,14,20])): lhs = r.choice(['[%s]','{a: %s}','[0, %s]','{["k"]: %s}']) % lhs
    rhs = r.choice(['src','[[1,2,3],[4,5],6]','{a:{b:1},b:[2,3],"c":4,1:5,x:6}','src'])
    form = r.choice(['(%s = %s);','(%s = %s);','x = (%s = %s);','(%s);','x = %s;','for (%s of [src]) ;','for (%s in {ab:1}) ;','((%s = %s) => 1)();','(async (%s = %s) => 1);','g(%s, %s);','(%s = %s = src);','x = [%s, %s];','(%s) => 1;','(async %s => 1);','(%s).k = 1;','var v = %s ? 1 : 2;', '(%s == %s);','x = %s, y = %s;'])
    n = form.count('%s')
    s = form % ((lhs, rhs)[:n] if n == 2 else (lhs,))
    wrap = r.choice(['%s','%s','(function(){ %s })();','(() => { %s })();','(function(){ "use strict"; %s })();','(function*(){ %s })().next();','(async function(){ %s })();','function z(){ function y(){ %s } y() } z();','with (o) { %s }','({ m() { %s } }).m();','class K { static { %s } }','(function(a, b){ %s })(1, 2);'])
    return wrap % s
PREL = r'''
var T = [];
var src = {a:[1,[2]], b:{a:3}, c:4, 0:[5], 1:{x:7}, [Symbol.iterator]() { var i = 0; return { next() { T.push("n" + i); return { done: i > 3, value: [i++, {a: i}] } }, return() { T.push("ret"); return {} } } } };
var a = 1, b = 2, x, y, o = {x: 0}; function F() { this.p = 1 } function f() { T.push("f"); return o } function g() { return arguments.length }
'''
def gen(r):
    return PREL + stmt(r) + '\n' + 'T.push(show([a, b, o, typeof x === "object" && x !== null ? Object.keys(x) : x]));'
def wrap(seed, c):
    return 'CASES.push([%d, %s]);' % (seed, json.dumps(c))
PRE = 'Object.assign(globalThis, {show, en}); var CASES = []; if (typeof process !== "undefined") process.on("unhandledRejection", () => {});\n'
POST = r'''
for (var i = 0; i < CASES.length; i++) {
  var seed = CASES[i][0], fn;
  try { fn = Function(CASES[i][1] + "\nreturn T.join(' ')"); } catch (e) { print(seed + " parse " + en(e)); continue; }
  try { print(seed + " " + fn()); } catch (e) { print(seed + " " + en(e)); }
}
'''
