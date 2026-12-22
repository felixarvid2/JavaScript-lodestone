// The `with` statement: lookups, `Symbol.unscopables`, closures and `eval` inside.
// Every line must print what `with.out` holds.
function t(name, run) {
  try {
    var r = run();
    print(name, r !== null && typeof r === 'object' ? JSON.stringify(r) : String(r));
  } catch (error) {
    print(name, 'throws', error.name + ': ' + error.message);
  }
}
var many='';for(let i=0;i<300;i++)many+='let v'+i+'='+i+';';
t('with',function(){var r;with({a:1,b:2}){r=a+b;a=5}return r});
t('with2',function(){var o={a:1};with(o){a=5;var a=6;c=7}delete globalThis.c;return o});
t('withf',function(){var o={k:3,f(){return this.k}};with(o){return f()}});
t('withclosure',function(){var o={k:3},f;with(o){f=()=>k}o.k=4;return f()});
t('withunscop',function(){var values=1;with([]){return values}});
t('witheval',function(){var o={k:3};with(o){eval('k=9;var w=1')}return [o.k,w]});
t('withdel',function(){var o={k:3};with(o){delete k}return o});
t('withnull',function(){with(null){}});
t('withtypeof',function(){with({}){return typeof nope}});
t('withinc',function(){var o={k:3};with(o){k++;k+=2}return o});
t('with fn eval name',function(){with({eval:x=>'mine'+x}){return eval('1')}});
t('wide2',Function(many+'with({q:1}){return ((a)=>eval("v299+a+q"))(1)}'));
t('reference first', function () { var o = {x: 1}, x = 'outer'; with (o) { x = (delete o.x, 2) } return [o.x, x] });
t('unscopables', function () { var x = 'outer', o = {x: 'inner', [Symbol.unscopables]: {x: true}}; with (o) { var seen = x; o[Symbol.unscopables].x = false; return [seen, x] } });
t('proxy', function () { var log = []; with (new Proxy({p: 1}, { has(o, k) { if (typeof k === 'string') log.push('has ' + k); return k in o }, get(o, k) { log.push('get ' + String(k)); return o[k] } })) { p } return log });
t('strict closure', function () { var o = {k: 1}; with (o) { return (function () { 'use strict'; k = 2; return o.k })() } });
t('nested', function () { var a = {x: 1, y: 1}, b = {y: 2}; with (a) with (b) { x += y; y = x } return [a, b] });
t('many', function () { var sum = 0; for (var i = 0; i < 40; i++) with ({i: {v: i}}) { var f = () => i.v; sum += f() } return sum });
t('break out', function () { outer: for (var i = 0; i < 3; i++) with ({j: i}) { if (j === 1) break outer } return i });
