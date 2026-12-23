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
