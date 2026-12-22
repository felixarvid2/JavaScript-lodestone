// Direct `eval`: the caller's bindings, `this`, `super` and private names, and
// the variables a sloppy one makes.
// Every line must print what `eval_scope.out` holds.
function t(name, run) {
  try {
    var r = run();
    print(name, r !== null && typeof r === 'object' ? JSON.stringify(r) : String(r));
  } catch (error) {
    print(name, 'throws', error.name + ': ' + error.message);
  }
}
var g=1;
t('local',function(){let a=5;return eval('a+1')});
t('write',function(){let a=5;eval('a=7');return a});
t('var',function(){eval('var x=3');return x});
t('var2',function(){eval('var x=3');eval('var x');return x});
t('fn',function(){eval('function q(){return 9}');return q()});
t('arg',function(b){eval('b=4');return b});
t('arguments',function(){return eval('arguments.length')});
t('closure',function(){let a=1;let f=eval('(()=>a++)');f();f();return a});
t('nested',function(){let a=1;return eval('let b=2; eval("a+b")')});
t('nestedfn',function(){let a=1;return (()=>{let c=3;return eval('eval("a+c")')})()});
t('strict',function(){'use strict';eval('var z=1');return typeof z});
t('strictin',function(){eval('"use strict";var z=1');return typeof z});
t('this',(function(){return eval('this.k')}).bind({k:8}));
t('global',function(){eval('g=5');return g});
t('const',function(){const c=1;eval('c=2')});
t('tdz',function(){let r=eval('u');let u=1;return r});
t('redecl',function(){let u=1;{eval('var u')}});
t('del',function(){eval('var x=3');let d=eval('delete x');return [d,typeof x]});
t('typeof',function(){return eval('typeof nope')});
t('newtarget',function(){return new (function(){this.a=eval('new.target')!==undefined})});
t('super',function(){class A{m(){return 1}};class B extends A{m(){return eval('super.m()')+1}};return new B().m()});
t('superctor',function(){class A{constructor(){this.q=4}};class B extends A{constructor(){eval('super()')}};return new B().q});
t('private',function(){class A{#p=3;m(){return eval('this.#p')}};return new A().m()});
t('field',function(){class A{x=eval('1+1')};return new A().x});
t('fieldargs',function(){class A{x=eval('arguments')};return new A().x});
t('param',function(){return (function(a=eval('var h=2;h'),b=h){return [a,b,typeof h]})()});
t('indirect',function(){let a=1;return (0,eval)('typeof a')});
t('spread',function(){let a=6;return eval(...['a'])});
t('shadow',function(){let a=6;let eval=x=>x+a;return 0});
t('nonstring',function(){return eval(42)});
t('loop',function(){let fs=[];for(let i=0;i<3;i++){fs.push(eval('()=>i'))}return fs.map(f=>f())});
t('gen',function(){function*g(){let a=1;yield eval('a+1');yield eval('a=5');yield a}return [...g()]});
t('completion',function(){return eval('1;if(true){2}')});
t('syntax',function(){eval('let let')});
t('arrowarg',function(){return (()=>eval('arguments[0]'))()});
t('manyargs',function(){let a=2;return eval('a',1,2,3,4,5,6,7,8,9)});
var many='';for(let i=0;i<300;i++)many+='let v'+i+'='+i+';';
t('wide',Function(many+'return eval("v0+v150+v299")'));
t('past a catch parameter', function () { try { throw 8 } catch (x) { eval('var x = 42') } var before = x; x = 'g'; return [before, x] });
t('eval in a catch', function () { try { throw 8 } catch (x) { eval('var x = 42'); return x } });
t('completion of try', function () { return eval("while (true) { try { 'try'; break } finally { 'finally' } }") });
t('completion of an empty catch', function () { return eval("try { 'try'; throw 1 } catch (e) {} finally { 'finally' }") });
t('redeclared', function () { let u = 1; return eval('var u') });
t('own functions', function () { var made = []; for (let i = 0; i < 40; i++) made.push(eval('(function (a) { let k = {i}; return () => k.i + a + i })(' + i + ')')); return made.reduce((sum, f) => sum + f(), 0) });
t('names made by eval', function () { var sum = 0; for (var i = 0; i < 40; i++) { eval('var n' + i + ' = {v: ' + i + '}'); sum += eval('n' + i + '.v') } return [sum, typeof n39, typeof n40] });
t('nested generators', function () { return eval('[...(function* () { for (let i = 0; i < 3; i++) yield eval("({i}).i") })()]') });
t('later script', function () { (0, eval)('var later = 1'); (0, eval)('let laterLet = 2'); return [later, typeof laterLet] });
