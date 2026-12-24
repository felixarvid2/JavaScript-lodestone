//! Which variable a name means: parameters with initializers, whose variables the body shares
//! unless it has a `var` of the same name (ECMA-262 FunctionDeclarationInstantiation), and
//! functions in blocks, which are the same object outside (Annex B.3.2). Then the places where
//! a fast path or QuickJS's order differed from ECMA-262.

use quickjs_oxide::engine::api::core::{Runtime, Value};
use quickjs_oxide_host::SystemHost;

/// Runs `program`, whose `print(got, want)` counts the pairs that differ as text.
fn check(program: &str) {
    let source = format!(
        "var wrong = []; const print = (...a) => {{
             const want = String(a.pop()), got = a.join(' ');
             if (got !== want) wrong.push(got + ' for ' + want);
         }};\n{program}\nwrong.join('; ')"
    );
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().unwrap();
    let result = context.eval(&source).unwrap();
    let Value::String(wrong) = result else {
        panic!("{result:?}");
    };
    assert_eq!(wrong.to_utf8_lossy(), "");
}

#[test]
fn parameters_are_one_variable_for_their_initializers_and_the_body() {
    check(
        r#"
function a(a, b=(a=5)){ return a }           print(a(1), 5);
function b(a, b=()=>a){ a=7; return b() }    print(b(1), 7);
function c(a, b=()=>a=8){ b(); return a }    print(c(1), 8);
function d(a, b=a++){ return [a,b] }         print(d(1), '2,1');
function e(n, m=n+=10){ return n }           print(e(1), 11);
function f({x}, g=()=>x){ x=7; return g() }  print(f({x:1}), 7);
print(((a, b=()=>a)=>{ a=3; return b() })(1), 3);
print(({m([p], g=()=>p){ p=4; return g() }}).m([1]), 4);
function g(a, b=eval('a=5')){ return a }     print(g(1), 5);
function h(a, b=()=>a){ var a; const x=a; a=2; return [x, a, b()] } print(h(1), '1,2,1');
function i(a, b=(a=6)){ var a; return a } print(i(1), 6);
function j(a, b=()=>a){ function a(){} return [typeof a, b()] } print(j(1), 'function,1');
function k({a}, b=()=>a){ var a; const x=a; a=2; return [x, a, b()] } print(k({a:1}), '1,2,1');
function l(a, b=()=>a){ { var a = 9 } return [a, b()] } print(l(1), '9,1');
function m(a, b=1){ a=2; return arguments[0] } print(m(1), 1);
function n(a, b=()=>a){ const s=()=>a; a=5; return [s(), b()] } print(n(1), '5,5');
function o(a, b=()=>a){ eval('a=5'); return b() } print(o(1), 5);
function* q(a, b=()=>a){ yield a; a=5; yield b() } print([...q(1)], '1,5');
function r(a, ...rest){ rest=[a]; return rest } print(r(1,2), '1');
function s(a=1, ...rest){ const f=()=>rest; rest=3; return f() } print(s(1,2), 3);
function t(arguments, b=()=>arguments){ arguments=2; return b() } print(t(1), 2);
function u(a, b=()=>arguments[0]){ return b() } print(u(4), 4);
function w(a, b=()=>a){ for (var i=0;i<1;i++){ let a=3 } { a=8 } return b() } print(w(1), 8);
function x(a, b=()=>a){ class C { static { a=4 } } return b() } print(x(1), 4);
function y(a = z, z){ return a } try { y() } catch (e) { print(e.name, 'ReferenceError') }
"#,
    );
}

#[test]
fn a_function_in_a_block_is_one_object_inside_and_outside() {
    check(
        r#"
{ function F(){} F.prototype.x=1; F.y=2 } print(typeof F.prototype.x, F.y, 'number 2');
(function(){ if (1) { function G(){} G.prototype.x=1 } print(new G().x, 1) })();
(function(){ var f=1; { f=2; function f(){} f=3 } print(f, 2) })();
{ gf=2; function gf(){} gf=3 } print(typeof gf, 'number');
var a; { a=f; function f(){} } print(a===f, true);
(function(){ switch(1){ case 1: h.t=1; function h(){} } print(h.t, 1) })();
(function(){ { function z(){return 1} function z(){return 2} } print(z(), 2) })();
eval('{ function E(){} E.q=4 }'); print(E.q, 4);
(function(){ eval('{ function E2(){} E2.q=4 }'); print(E2.q, 4) })();
if (1) function I(){ } print(typeof I, 'function');
lab: function L(){ } print(typeof L, 'function');
(function(){ for (var i=0;i<2;i++) { var o=w; function w(){ return i } } print(o===w, true) })();
(function(){ { let c=()=>k; function k(){} k=5; print(c(), 5) } print(typeof k,'function') })();
(function(){ print(typeof p, 'undefined'); { print(typeof p, 'function'); function p(){} } print(typeof p,'function') })();
(function(){ with({d:7}) { function d(){} } print(typeof d, 'function') })();
"#,
    );
}

#[test]
fn leaving_an_array_early_calls_the_return_that_a_script_gave_its_iterator() {
    check(
        r#"
var log=[]; const AIP=Object.getPrototypeOf([][Symbol.iterator]());
Object.prototype.return=function(){ log.push(Object.prototype.toString.call(this)); return {} };
var [x]=[1,2]; print(log.length, 1);
var [y,z,w]=[1,2]; print(log.length, 1);
for (const v of [1,2]) break; print(log.length, 2);
for (const v of [1,2]) ; print(log.length, 2);
try { for (const v of [1,2]) throw 5 } catch(e){ print(e, 5) } print(log.length, 3);
try { new Map([1,2]) } catch(e){} print(log.length, 4);
var h=[1,,3]; Object.defineProperty(h,1,{get(){throw 7}}); try { for (const v of h); } catch(e){ print(e,7) } print(log.length, 4);
var rest; AIP.return=function(){ rest=this.next().value; return {} }; for (const v of [1,2,3]) break; print(rest, 2);
AIP.return=function(){ return 1 }; try { var [a]=[1,2]; print('no throw','') } catch(e){ print(e.name,'TypeError') }
AIP.return=null; var [b]=[4,5]; print(b,4);
print(log.join(), "[object Array Iterator],[object Array Iterator],[object Array Iterator],[object Array Iterator]");
delete Object.prototype.return; delete AIP.return;
print(eval('08.1_1'), 8.11); print((()=>{try{return eval('08_1')}catch(e){return e.name}})(),'SyntaxError');
"#,
    );
}

#[test]
fn a_missing_base_throws_before_its_key_converts() {
    check(
        r#"
var calls = 0;
const key = { toString() { calls++; return 'p' } };
const name = (f) => { try { f(); return 'nothing' } catch (e) { return e.name } };
let none;
print(name(() => null[key] = 1), 'TypeError');
print(name(() => none[key] = 1), 'TypeError');
print(name(() => { [null[key]] = [1] }), 'TypeError');
print(name(() => { for (null[key] in { a: 1 }); }), 'TypeError');
print(name(() => delete null[key]), 'TypeError');
print(calls, 0);
const o = {}; o[key] = 1; delete o[key]; print(calls, 2);
"#,
    );
}

#[test]
fn an_array_inside_itself_joins_as_nothing() {
    check(
        r#"
var a = [1]; a.push(a); print(a.join(), '1,'); print(String(a), '1,'); print(a.toLocaleString(), '1,');
var b = [1], c = [b, 2]; b.push(c); print(String(b), '1,,2');
var d = [1, 2]; print([d, d].join('|'), '1,2|1,2');
var e = [{ toString() { throw 1 } }]; try { e.join() } catch {} e[0] = 5; print(e.join(), '5');
"#,
    );
}

/// A scope with many names finds them by an index: the last of a name, or an earlier one where
/// the last is only the caller's.
#[test]
fn a_name_is_found_among_many() {
    check(
        r#"
const n = 3000, each = (f) => Array.from({ length: n }, (_, i) => f(i));
const many = each((i) => `var v${i} = ${i};`).join('');
const sum = each((i) => 'v' + i).join('+');
print((0, eval)(`(function () { ${many} return function () { return ${sum} } })()()`), n * (n - 1) / 2);
(0, eval)(each((i) => `function f${i}() { return ${i} }`).join(''));
print(f0() + f2999(), 2999);
print(new Function(each((i) => `function f${i % 9}() { return ${i} }`).join('') + 'return f0() + f8()')(), 2997 + 2996);
function outer(code) { 'x'; var a0 = 0, a1 = 1, a2 = 2, a3 = 3, a4 = 4, a5 = 5, a6 = 6, a7 = 7, a8 = 8, a9 = 9;
  const got = eval(code); return [got, a0, a9] }
print(outer('var a9 = 90; (() => a9 + a0)()'), '90,0,90');
print(outer('"use strict"; var a9 = 90, a0 = 5; (() => a9 + a0)()'), '95,0,9');
print(outer('function a9() { return 5 } a9 = a9() + a1; a9'), '6,0,6');
print(outer('"use strict"; { let a9 = 1; { let a9 = 2 } a0 = a9 } a0'), '1,1,9');
"#,
    );
}

/// `toExponential()` has the digits of `toString`, also at powers of two, where a shorter
/// number than the nearest one reads back as the same value.
#[test]
fn the_shortest_exponential_is_that_of_the_string() {
    check(
        r#"
print((2 ** -44).toExponential(), '5.684341886080802e-14');
print((2 ** -1017).toExponential(), '7.120236347223045e-307');
print((-5e-324).toExponential(), '-5e-324'); print((0).toExponential(), '0e+0');
print((1e21).toExponential(), '1e+21'); print((123.456).toExponential(), '1.23456e+2');
const digits = (s) => s.replace(/e.*/, '').replace('.', '').replace(/^0+|0+$/g, '');
const other = [];
for (let e = -1074; e < 1024; e++) {
  const v = 2 ** e, s = v.toExponential();
  if (+s !== v || digits(s) !== digits(String(v))) other.push(e);
}
print(other.length, 0);
"#,
    );
}

#[test]
fn a_direct_eval_in_the_body_declares_outside_the_parameters() {
    check(
        r#"
function a(p=1, q=()=>p){ eval('var p=2'); return [p, q()] }          print(a(), '2,1');
function b(p=1, q=()=>p){ eval('var p'); return [p, q()] }            print(b(), ',1');
function c(p=1, q=()=>p){ eval('function p(){}'); return [typeof p, q()] }
                                                                      print(c(), 'function,1');
function d(p=1){ var r=[p], g=()=>p; r.push(g()); eval('var p=2'); r.push(p, g()); return r }
                                                                      print(d(), '1,1,2,2');
function e(p=1, q=()=>p){ eval('p=3'); return [p, q()] }              print(e(), '3,3');
function f(p=1, q=()=>p){ var p; eval('var p=2'); return [p, q()] }   print(f(), '2,1');
function g(p=1){ eval('var p=2'); return [delete p, p, delete p, p] } print(g(), 'true,1,false,1');
function h({p}, q=()=>p){ eval('var p=9'); return [p, q()] }          print(h({p: 2}), '9,2');
function i(p=1){ eval('var arguments=8'); return arguments }          print(i(), 8);
function j(p=1, q=()=>arguments){ eval('var arguments=7'); return [arguments, q().length] }
                                                                      print(j(3), '7,1');
function k(p=1){ eval('var arguments'); return arguments }            print(k(1, 2), '');
function l(p=1){ var arguments; eval('var arguments=8'); return arguments }
                                                                      print(l(), 8);
"#,
    );
}

#[test]
fn a_direct_eval_shares_the_arguments_object_of_a_simple_parameter_list() {
    check(
        r#"
function a(){ eval('var arguments = 1'); return arguments }           print(a(5), 1);
function b(){ eval('var arguments'); return arguments.length }        print(b(5, 6), 2);
function c(x){ eval('var arguments = 1'); x = 2; return [typeof x, arguments] }
                                                                     print(c(0), 'number,1');
function d(){ eval('function arguments(){}'); return typeof arguments } print(d(), 'function');
function e(){ return eval('var arguments = 3; arguments') }           print(e(), 3);
"#,
    );
}

#[test]
fn a_direct_eval_can_hide_the_name_of_a_function_expression() {
    check(
        r#"
var a = function h(){ eval('var h = 1'); return h };                  print(a(), 1);
var b = function h(){ var q = () => h; eval('var h = 1'); return [q(), eval('h')] };
                                                                     print(b(), '1,1');
var c = function h(p = eval('var h = 2'), q = () => h){ return [q(), h] }; print(c(), '2,2');
var d = function h(){ return eval('var h; h') };                      print(d(), '');
var e = function h(){ eval('h = 3'); return typeof h };               print(e(), 'function');
var f = function h(){ eval('var h = 1'); delete h; return typeof h };  print(f(), 'function');
"#,
    );
}

#[test]
fn var_arguments_is_apart_from_the_arguments_object_of_the_parameters() {
    check(
        r#"
function a(p=()=>arguments){ var arguments; return [typeof arguments, arguments === p()] }
                                                                     print(a(), 'object,true');
function b(x, p=()=>arguments){ var arguments = 1; return [arguments, typeof p(), p().length] }
                                                                     print(b(1), '1,object,1');
function c(p=()=>arguments){ var r = arguments.length; arguments = 3; return [r, typeof p(), arguments] }
                                                                     print(c(), '0,number,3');
function d(p=()=>arguments){ var arguments; var r = arguments.length; arguments = 3; return [r, typeof p(), arguments] }
                                                                     print(d(), '0,object,3');
function e(p=()=>arguments){ function arguments(){}; return [typeof arguments, typeof p()] }
                                                                     print(e(), 'function,object');
function f(p=()=>()=>arguments){ var {arguments} = {arguments: 1}; return [arguments, p()()[1]] }
                                                                     print(f(undefined, 'x'), '1,x');
function g(p=arguments){ var arguments = 1; return [p.length, arguments] }
                                                                     print(g(undefined, 2), '2,1');
"#,
    );
}

#[test]
fn a_block_function_of_eval_code_writes_the_var_past_a_catch_parameter() {
    check(
        r#"
function a(){ var r = []; try { throw 1 } catch (e) { eval('{ function e(){} }'); r.push(e) }
  r.push(typeof e); return r }                                       print(a(), '1,function');
function b(){ var e = 7; try { throw 1 } catch (e) { eval('{ function e(){} }'); var seen = e }
  return [seen, typeof e] }                                          print(b(), '1,function');
function c(e){ try { throw 1 } catch (e) { eval('if (true) function e(){}'); var seen = e }
  return [seen, typeof e] }                                          print(c(7), '1,function');
function d(){ var o = {f: 1}; with (o) { eval('{ function f(){} }') } return [o.f, typeof f] }
                                                                     print(d(), '1,function');
function g(){ try { throw 1 } catch (e) { eval('eval("switch (0) { case 0: function e(){} }")');
  var seen = e } return [seen, typeof e] }                           print(g(), '1,function');
"#,
    );
}

#[test]
fn a_later_lexical_declaration_around_a_block_rules_out_the_var() {
    // Padded, so that the function is compiled when it is called.
    let pad = "/* padding padding padding padding padding padding padding padding \
               padding padding padding padding padding padding padding padding */";
    check(&format!(
        r#"
function a(){{ {pad} {{ {{ function x(){{}} }} let x = 1 }} return typeof x }}  print(a(), 'undefined');
function b(){{ {pad} switch (1) {{ case 1: {{ function z(){{}} }} case 2: let z }} return typeof z }}
                                                                     print(b(), 'undefined');
function c(){{ {pad} {{ if (1) function w(){{}}; let w }} return typeof w }} print(c(), 'undefined');
function d(){{ {pad} {{ {{ function x(){{}} }} class x {{}} }}
  {{ function x(){{}} }} return typeof x }}                              print(d(), 'function');
function e(){{ {pad} function inner(){{ {{ {{ function y(){{}} }} const y = 1 }} return typeof y }}
  return inner() }}                                                    print(e(), 'undefined');
{{ {{ function g1(){{}} }} let g1 }}                                     print(typeof g1, 'undefined');
print(eval('{{ {{ function g2(){{}} }} let g2 }} typeof g2'), 'undefined');
"#
    ));
}

#[test]
fn var_arguments_starts_with_what_the_initializers_left() {
    check(
        r#"
function a(p=(arguments=5)){ var arguments; return arguments }        print(a(), 5);
function b(p=(arguments=5), q=()=>arguments){ var arguments = 7; return [arguments, q()] }
                                                                     print(b(), '7,5');
function c(p=(arguments=5)){ function arguments(){}; return typeof arguments }
                                                                     print(c(), 'function');
function d(p=eval('arguments=5')){ var arguments; return arguments }  print(d(), 5);
function e(p=eval('arguments=5')){ return arguments }                print(e(), 5);
"#,
    );
}

#[test]
fn the_heritage_and_computed_keys_of_a_class_are_strict_code() {
    check(
        r#"
function name(f){ try { f(); return 'ran' } catch (e) { return e.name } }
var frozen = Object.freeze({p: 1});
print(name(() => { class b { [undeclared1 = 4](){} } }), 'ReferenceError');
print(name(() => { class b extends (undeclared2 = null) {} }), 'ReferenceError');
print(name(function(){ class b { [frozen.p = 4](){} } }), 'TypeError');
print(name(function(){ class b { static [++frozen.p](){} } }), 'TypeError');
print(name(function(){ class b { [delete Object.prototype](){} } }), 'TypeError');
print(name(function(){ class b { [undeclared3 = 1] = 2 } }), 'ReferenceError');
print(name(function(){ class b { get [eval('undeclared4 = 1')](){} } }), 'ReferenceError');
print(name(function(){ class b { [(() => (undeclared5 = 1))()](){} } }), 'ReferenceError');
print(name(function(){ class b { [class { [undeclared6 = 1](){} }](){} } }), 'ReferenceError');
function scope(){ var k, o = {q: 'sq'}; var m = {__proto__: o, m(){
  class b { static [k = typeof this + super.q + arguments[0]](){ return 1 } } return k }};
  return m.m('a') }
print(scope(), 'objectsqa');
function keeps(){ class b { [eval('var ee = 1; ee')](){} } return typeof ee }
print(keeps(), 'undefined');
function* g(){ class b { static [yield 1](){ return 2 } } yield b.x() }
var i = g(); i.next(); print(i.next('x').value, 2);
"#,
    );
}
