//! Errors a page sees are worded as browsers word them.

use boa_engine::{Context, Source};

fn answer(script: &str) -> String {
    let context = &mut Context::default();
    let value = match context.eval(Source::from_bytes(script)) {
        Ok(value) => value,
        Err(error) => return format!("threw {error}"),
    };
    let text = value.to_string(context).expect("a text");
    text.to_std_string_escaped()
}

/// What calling the function `code` is throws.
fn thrown(code: &str) -> String {
    answer(&format!(
        "try {{ ({code})(); 'nothing' }} catch (e) {{ `${{e.name}}: ${{e.message}}` }}"
    ))
}

/// Each with the message a browser gives.
const CASES: &[(&str, &str)] = &[
    (
        "()=>{let u;return u.foo}",
        "TypeError: Cannot read properties of undefined (reading 'foo')",
    ),
    (
        "()=>{let o={a:{}};return o.a.b.c}",
        "TypeError: Cannot read properties of undefined (reading 'c')",
    ),
    (
        "()=>{let u=null;return u.foo}",
        "TypeError: Cannot read properties of null (reading 'foo')",
    ),
    (
        "()=>{let u;return u[0]}",
        "TypeError: Cannot read properties of undefined (reading '0')",
    ),
    (
        "()=>{let u,k='zz';return u[k]}",
        "TypeError: Cannot read properties of undefined (reading 'zz')",
    ),
    (
        "()=>{let u,k={};return u[k]}",
        "TypeError: Cannot read properties of undefined (reading '#<Object>')",
    ),
    (
        "()=>{let u;return u[Symbol('q')]}",
        "TypeError: Cannot read properties of undefined (reading 'Symbol(q)')",
    ),
    (
        "()=>{let u;u.foo=1}",
        "TypeError: Cannot set properties of undefined (setting 'foo')",
    ),
    (
        "()=>{let u=null;u[3]=1}",
        "TypeError: Cannot set properties of null (setting '3')",
    ),
    (
        "()=>{let u,k='zz';u[k]=2}",
        "TypeError: Cannot set properties of undefined (setting 'zz')",
    ),
    (
        "()=>{let u;u.foo()}",
        "TypeError: Cannot read properties of undefined (reading 'foo')",
    ),
    (
        "()=>{let u;u.a.b()}",
        "TypeError: Cannot read properties of undefined (reading 'a')",
    ),
    (
        "()=>{let u;delete u.x}",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>{let u;u.x++}",
        "TypeError: Cannot read properties of undefined (reading 'x')",
    ),
    (
        "()=>{let g={};g.patch()}",
        "TypeError: g.patch is not a function",
    ),
    ("()=>{let g;g()}", "TypeError: g is not a function"),
    (
        "()=>{let g={},k='x';g[k]()}",
        "TypeError: g[k] is not a function",
    ),
    (
        "()=>{let g={};g['a-b']()}",
        "TypeError: g.a-b is not a function",
    ),
    (
        "()=>{let g={a:{}};g.a.b(1,2)}",
        "TypeError: g.a.b is not a function",
    ),
    (
        "()=>{let g={f(){return {}}};g.f(1).q()}",
        "TypeError: g.f(...).q is not a function",
    ),
    (
        "()=>{let g={f(){}};g.f()()}",
        "TypeError: g.f(...) is not a function",
    ),
    (
        "()=>{let g={a:5};return g.a()}",
        "TypeError: g.a is not a function",
    ),
    ("()=>{let g={};g.x`t`}", "TypeError: g.x is not a function"),
    (
        "()=>{let g={};return g?.x()}",
        "TypeError: g?.x is not a function",
    ),
    (
        "()=>{let g={};g.x(...[1])}",
        "TypeError: g.x is not a function",
    ),
    (
        "()=>{new Date().foo()}",
        "TypeError: (intermediate value).foo is not a function",
    ),
    (
        "()=>{'abc'.foo()}",
        r#"TypeError: "abc".foo is not a function"#,
    ),
    (
        "function(){this.zip()}",
        "TypeError: this.zip is not a function",
    ),
    ("()=>{let s=5;s()}", "TypeError: s is not a function"),
    (
        "()=>{noSuchFn()}",
        "ReferenceError: noSuchFn is not defined",
    ),
    (
        "()=>{missingVar}",
        "ReferenceError: missingVar is not defined",
    ),
    (
        "()=>{missingVar.x}",
        "ReferenceError: missingVar is not defined",
    ),
    (
        "()=>typeof missingVar.x",
        "ReferenceError: missingVar is not defined",
    ),
    (
        "()=>{'use strict';undeclared=1}",
        "ReferenceError: undeclared is not defined",
    ),
    (
        "()=>{let g={};new g.Foo()}",
        "TypeError: g.Foo is not a constructor",
    ),
    ("()=>{let g;new g}", "TypeError: g is not a constructor"),
    (
        "()=>{new (()=>1)}",
        "TypeError: (intermediate value) is not a constructor",
    ),
    (
        "()=>{let f=()=>1;new f()}",
        "TypeError: f is not a constructor",
    ),
    (
        "()=>{let g={m(){}};new g.m()}",
        "TypeError: g.m is not a constructor",
    ),
    (
        "()=>{new Math.max()}",
        "TypeError: Math.max is not a constructor",
    ),
    ("()=>{new 5}", "TypeError: 5 is not a constructor"),
    (
        "()=>{const c=1;c=2}",
        "TypeError: Assignment to constant variable.",
    ),
    (
        "()=>{const c=1;c++}",
        "TypeError: Assignment to constant variable.",
    ),
    (
        "()=>{x;let x}",
        "ReferenceError: Cannot access 'x' before initialization",
    ),
    (
        "()=>{x=1;let x}",
        "ReferenceError: Cannot access 'x' before initialization",
    ),
    (
        "()=>{f();let q=1;function f(){return q}}",
        "ReferenceError: Cannot access 'q' before initialization",
    ),
    (
        "()=>{class A{constructor(){}};A()}",
        "TypeError: Class constructor A cannot be invoked without 'new'",
    ),
    (
        "()=>{class A{};class B extends A{constructor(){}};new B}",
        "ReferenceError: Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
    ),
    (
        "()=>{class A{};class B extends A{constructor(){super();super()}};new B}",
        "ReferenceError: Super constructor may only be called once",
    ),
    (
        "()=>{class A extends undefined{}}",
        "TypeError: Class extends value undefined is not a constructor or null",
    ),
    (
        "()=>{let q=5;class A extends q{}}",
        "TypeError: Class extends value 5 is not a constructor or null",
    ),
    ("()=>{Map()}", "TypeError: Constructor Map requires 'new'"),
    (
        "()=>{Promise()}",
        "TypeError: Promise constructor cannot be invoked without 'new'",
    ),
    (
        "()=>{new Promise()}",
        "TypeError: Promise resolver undefined is not a function",
    ),
    (
        "()=>{new Promise(5)}",
        "TypeError: Promise resolver 5 is not a function",
    ),
    ("()=>[...undefined]", "TypeError: undefined is not iterable"),
    (
        "()=>{let o={};return [...o]}",
        "TypeError: o is not iterable",
    ),
    (
        "()=>{let o={};return [...o.list]}",
        "TypeError: o.list is not iterable",
    ),
    (
        "()=>{let o={};for(const x of o){}}",
        "TypeError: o is not iterable",
    ),
    (
        "()=>{let o={};for(const x of o.items){}}",
        "TypeError: o.items is not iterable",
    ),
    (
        "()=>new Map([1])",
        "TypeError: Iterator value 1 is not an entry object",
    ),
    (
        "()=>new Map(5)",
        "TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>new Set(5)",
        "TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>new Set({})",
        "TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>{Promise.all.call(5)}",
        "TypeError: Promise.all called on non-object",
    ),
    (
        "()=>Object.fromEntries(5)",
        "TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>Object.fromEntries([1])",
        "TypeError: Iterator value 1 is not an entry object",
    ),
    (
        "()=>{for(const x of {[Symbol.iterator](){return 5}}){}}",
        "TypeError: Result of the Symbol.iterator method is not an object",
    ),
    (
        "()=>{for(const x of {[Symbol.iterator](){return {next(){return 1}}}}){}}",
        "TypeError: Iterator result 1 is not an object",
    ),
    (
        "()=>{let[x]={[Symbol.iterator](){return {}}}}",
        "TypeError: undefined is not a function",
    ),
    (
        "()=>{let{a}=undefined}",
        "TypeError: Cannot destructure property 'a' of 'undefined' as it is undefined.",
    ),
    (
        "()=>{let{a}=null}",
        "TypeError: Cannot destructure property 'a' of 'null' as it is null.",
    ),
    (
        "()=>{let u;let{a}=u}",
        "TypeError: Cannot destructure property 'a' of 'u' as it is undefined.",
    ),
    (
        "()=>{let o={};let{a}=o.b}",
        "TypeError: Cannot destructure property 'a' of 'o.b' as it is undefined.",
    ),
    (
        "()=>(({a})=>a)()",
        "TypeError: Cannot destructure property 'a' of 'undefined' as it is undefined.",
    ),
    (
        "()=>(({a})=>a)(null)",
        "TypeError: Cannot destructure property 'a' of 'object null' as it is null.",
    ),
    (
        "()=>{let u;let{a:{b}}={a:u}}",
        "TypeError: Cannot read properties of undefined (reading 'b')",
    ),
    (
        "()=>{let{}=undefined}",
        "TypeError: Cannot destructure 'undefined' as it is undefined.",
    ),
    (
        "()=>{let k='q';let{[k]:z}=undefined}",
        "TypeError: Cannot destructure 'undefined' as it is undefined.",
    ),
    (
        "()=>{let{...r}=undefined}",
        "TypeError: Cannot destructure 'undefined' as it is undefined.",
    ),
    (
        "()=>(function({a,b}){})()",
        "TypeError: Cannot destructure property 'a' of 'undefined' as it is undefined.",
    ),
    (
        "()=>(([a])=>a)()",
        "TypeError: undefined is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>'a' in 'b'",
        "TypeError: Cannot use 'in' operator to search for 'a' in b",
    ),
    (
        "()=>1 in 5",
        "TypeError: Cannot use 'in' operator to search for '1' in 5",
    ),
    (
        "()=>'a' in undefined",
        "TypeError: Cannot use 'in' operator to search for 'a' in undefined",
    ),
    (
        "()=>({}) instanceof 5",
        "TypeError: Right-hand side of 'instanceof' is not an object",
    ),
    (
        "()=>({}) instanceof ({})",
        "TypeError: Right-hand side of 'instanceof' is not callable",
    ),
    (
        "()=>({}) instanceof undefined",
        "TypeError: Right-hand side of 'instanceof' is not an object",
    ),
    (
        "()=>({}) instanceof (()=>1)",
        "TypeError: Function has non-object prototype 'undefined' in instanceof check",
    ),
    (
        "()=>JSON.parse('{a')",
        "SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)",
    ),
    (
        "()=>JSON.parse('')",
        "SyntaxError: Unexpected end of JSON input",
    ),
    (
        "()=>JSON.parse('abc')",
        r#"SyntaxError: Unexpected token 'a', "abc" is not valid JSON"#,
    ),
    (
        r#"()=>JSON.parse('{"a":1,}')"#,
        "SyntaxError: Expected double-quoted property name in JSON at position 7 (line 1 column 8)",
    ),
    (
        "()=>JSON.parse('[1,]')",
        r#"SyntaxError: Unexpected token ']', "[1,]" is not valid JSON"#,
    ),
    (
        "()=>JSON.parse('[1 2]')",
        "SyntaxError: Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)",
    ),
    (
        r#"()=>JSON.parse('{"a" 1}')"#,
        "SyntaxError: Expected ':' after property name in JSON at position 5 (line 1 column 6)",
    ),
    (
        r#"()=>JSON.parse('{"a":1 "b"}')"#,
        "SyntaxError: Expected ',' or '}' after property value in JSON at position 7 (line 1 column 8)",
    ),
    (
        "()=>JSON.parse(undefined)",
        r#"SyntaxError: "undefined" is not valid JSON"#,
    ),
    (
        "()=>JSON.parse('<html>')",
        r#"SyntaxError: Unexpected token '<', "<html>" is not valid JSON"#,
    ),
    (
        r#"()=>JSON.parse('{"a":"x')"#,
        "SyntaxError: Unterminated string in JSON at position 7 (line 1 column 8)",
    ),
    (
        "()=>JSON.parse('1 1')",
        "SyntaxError: Unexpected non-whitespace character after JSON at position 2 (line 1 column 3)",
    ),
    (
        r#"()=>JSON.parse('"\n"')"#,
        "SyntaxError: Bad control character in string literal in JSON at position 1 (line 1 column 2)",
    ),
    (
        r#"()=>JSON.parse('"\\q"')"#,
        "SyntaxError: Bad escaped character in JSON at position 2 (line 1 column 3)",
    ),
    (
        r#"()=>JSON.parse('{"a":')"#,
        "SyntaxError: Unexpected end of JSON input",
    ),
    (
        "()=>JSON.parse('-')",
        "SyntaxError: No number after minus sign in JSON at position 1 (line 1 column 2)",
    ),
    (
        "()=>JSON.parse('01')",
        "SyntaxError: Unexpected number in JSON at position 1 (line 1 column 2)",
    ),
    (
        "()=>JSON.parse('1.')",
        "SyntaxError: Unterminated fractional number in JSON at position 2 (line 1 column 3)",
    ),
    (
        "()=>JSON.parse({})",
        r#"SyntaxError: "[object Object]" is not valid JSON"#,
    ),
    (
        "()=>JSON.parse('tru')",
        "SyntaxError: Unexpected end of JSON input",
    ),
    (
        r#"()=>JSON.parse('\n\n {"a":1,\n b}')"#,
        "SyntaxError: Expected double-quoted property name in JSON at position 12 (line 4 column 2)",
    ),
    (
        r#"()=>JSON.parse('"\\u12"')"#,
        "SyntaxError: Bad Unicode escape in JSON at position 5 (line 1 column 6)",
    ),
    (
        r#"()=>JSON.parse('{"a":1')"#,
        "SyntaxError: Expected ',' or '}' after property value in JSON at position 6 (line 1 column 7)",
    ),
    (
        "()=>JSON.parse('[1')",
        "SyntaxError: Expected ',' or ']' after array element in JSON at position 2 (line 1 column 3)",
    ),
    (
        "()=>JSON.parse('1e')",
        "SyntaxError: Exponent part is missing a number in JSON at position 2 (line 1 column 3)",
    ),
    (
        r#"()=>JSON.parse("{'a':1}")"#,
        "SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)",
    ),
    (
        "()=>JSON.stringify(1n)",
        "TypeError: Do not know how to serialize a BigInt",
    ),
    (
        "()=>{(function f(){return 1+f()})()}",
        "RangeError: Maximum call stack size exceeded",
    ),
    ("()=>new Array(-1)", "RangeError: Invalid array length"),
    ("()=>{[].length=-1}", "RangeError: Invalid array length"),
    (
        "()=>new Uint8Array(-1)",
        "RangeError: Invalid typed array length: -1",
    ),
    (
        "()=>new ArrayBuffer(-1)",
        "RangeError: Invalid array buffer length",
    ),
    (
        "()=>1n+1",
        "TypeError: Cannot mix BigInt and other types, use explicit conversions",
    ),
    (
        "()=>+1n",
        "TypeError: Cannot convert a BigInt value to a number",
    ),
    (
        "()=>BigInt(1.5)",
        "RangeError: The number 1.5 cannot be converted to a BigInt because it is not an integer",
    ),
    (
        "()=>BigInt('x')",
        "SyntaxError: Cannot convert x to a BigInt",
    ),
    (
        "()=>BigInt(undefined)",
        "TypeError: Cannot convert undefined to a BigInt",
    ),
    ("()=>1n/0n", "RangeError: Division by zero"),
    (
        "()=>Number(Symbol('a'))",
        "TypeError: Cannot convert a Symbol value to a number",
    ),
    (
        "()=>''+Symbol('a')",
        "TypeError: Cannot convert a Symbol value to a string",
    ),
    (
        "()=>`${Symbol('a')}`",
        "TypeError: Cannot convert a Symbol value to a string",
    ),
    (
        "()=>+Symbol('a')",
        "TypeError: Cannot convert a Symbol value to a number",
    ),
    (
        "()=>+{valueOf(){return {}},toString(){return {}}}",
        "TypeError: Cannot convert object to primitive value",
    ),
    (
        "()=>+{[Symbol.toPrimitive]:1}",
        "TypeError: number 1 is not a function",
    ),
    (
        "()=>({}).x.y",
        "TypeError: Cannot read properties of undefined (reading 'y')",
    ),
    (
        "()=>[].reduce((a,b)=>a)",
        "TypeError: Reduce of empty array with no initial value",
    ),
    (
        "()=>[].reduceRight((a,b)=>a)",
        "TypeError: Reduce of empty array with no initial value",
    ),
    (
        "()=>[1].map(undefined)",
        "TypeError: undefined is not a function",
    ),
    ("()=>[1].map(5)", "TypeError: number 5 is not a function"),
    ("()=>[1].forEach({})", "TypeError: object is not a function"),
    (
        "()=>[1].filter('abc')",
        r#"TypeError: string "abc" is not a function"#,
    ),
    (
        "()=>[1].sort(5)",
        "TypeError: The comparison function must be either a function or undefined: 5",
    ),
    (
        "()=>[1].find(null)",
        "TypeError: object null is not a function",
    ),
    ("()=>'a'.repeat(-1)", "RangeError: Invalid count value: -1"),
    (
        "()=>'a'.repeat(Infinity)",
        "RangeError: Invalid count value: Infinity",
    ),
    (
        "()=>(1).toString(99)",
        "RangeError: toString() radix argument must be between 2 and 36",
    ),
    (
        "()=>(1).toFixed(101)",
        "RangeError: toFixed() digits argument must be between 0 and 100",
    ),
    (
        "()=>(1).toPrecision(0)",
        "RangeError: toPrecision() argument must be between 1 and 100",
    ),
    (
        "()=>(1).toExponential(-1)",
        "RangeError: toExponential() argument must be between 0 and 100",
    ),
    (
        "()=>'a'.normalize('x')",
        "RangeError: The normalization form should be one of NFC, NFD, NFKC, NFKD.",
    ),
    (
        "()=>'a'.matchAll(/x/)",
        "TypeError: String.prototype.matchAll called with a non-global RegExp argument",
    ),
    (
        "()=>'a'.replaceAll(/x/,'')",
        "TypeError: String.prototype.replaceAll called with a non-global RegExp argument",
    ),
    (
        "()=>new Date(NaN).toISOString()",
        "RangeError: Invalid time value",
    ),
    (
        "()=>String.fromCodePoint(-1)",
        "RangeError: Invalid code point -1",
    ),
    (
        "()=>'abc'.startsWith(/a/)",
        "TypeError: First argument to String.prototype.startsWith must not be a regular expression",
    ),
    (
        "()=>Object.setPrototypeOf({},5)",
        "TypeError: Object prototype may only be an Object or null: 5",
    ),
    (
        "()=>Object.setPrototypeOf(undefined,{})",
        "TypeError: Object.setPrototypeOf called on null or undefined",
    ),
    (
        "()=>Object.create(5)",
        "TypeError: Object prototype may only be an Object or null: 5",
    ),
    (
        "()=>Object.create(undefined)",
        "TypeError: Object prototype may only be an Object or null: undefined",
    ),
    (
        "()=>Object.keys(undefined)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>Object.keys(null)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>Object.entries(undefined)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>Object.assign(undefined)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>Object.defineProperty(5,'a',{})",
        "TypeError: Object.defineProperty called on non-object",
    ),
    (
        "()=>Object.defineProperty({},'a',5)",
        "TypeError: Property description must be an object: 5",
    ),
    (
        "()=>Object.defineProperty({},'a',{get:5})",
        "TypeError: Getter must be a function: 5",
    ),
    (
        "()=>Object.defineProperty({},'a',{get(){},value:1})",
        "TypeError: Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, #<Object>",
    ),
    (
        "()=>Object.getPrototypeOf(undefined)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>{let a={},b=Object.create(a);Object.setPrototypeOf(a,b)}",
        "TypeError: Cyclic __proto__ value",
    ),
    (
        "()=>Object.defineProperty(Object.freeze({}),'a',{value:1})",
        "TypeError: Cannot define property a, object is not extensible",
    ),
    (
        "()=>{'use strict';Object.freeze({a:1}).a=2}",
        "TypeError: Cannot assign to read only property 'a' of object '#<Object>'",
    ),
    (
        "()=>{'use strict';Object.freeze([1])[0]=2}",
        "TypeError: Cannot assign to read only property '0' of object '[object Array]'",
    ),
    (
        "()=>{'use strict';Object.freeze([1]).push(2)}",
        "TypeError: Cannot add property 1, object is not extensible",
    ),
    (
        "()=>{'use strict';Object.freeze({}).b=2}",
        "TypeError: Cannot add property b, object is not extensible",
    ),
    (
        "()=>{'use strict';delete Object.freeze({a:1}).a}",
        "TypeError: Cannot delete property 'a' of #<Object>",
    ),
    (
        "()=>{'use strict';({get a(){return 1}}).a=2}",
        "TypeError: Cannot set property a of #<Object> which has only a getter",
    ),
    (
        "()=>{'use strict';(5).x=1}",
        "TypeError: Cannot create property 'x' on number '5'",
    ),
    (
        "()=>{'use strict';'abc'.length=1}",
        "TypeError: Cannot assign to read only property 'length' of string 'abc'",
    ),
    (
        "()=>{'use strict';'abc'[0]='x'}",
        "TypeError: Cannot assign to read only property '0' of string 'abc'",
    ),
    (
        "()=>{'use strict';undefined=1}",
        "TypeError: Cannot assign to read only property 'undefined' of object '#<Object>'",
    ),
    (
        "()=>{'use strict';class A{static get z(){return 1}};A.z=1}",
        "TypeError: Cannot set property z of class A{static get z(){return 1}} which has only a getter",
    ),
    (
        "()=>{'use strict';delete [].length}",
        "TypeError: Cannot delete property 'length' of [object Array]",
    ),
    (
        "()=>{'use strict';(function f(){f=1})()}",
        "TypeError: Assignment to constant variable.",
    ),
    (
        "()=>Map.prototype.get.call({},1)",
        "TypeError: Method Map.prototype.get called on incompatible receiver #<Object>",
    ),
    (
        "()=>Map.prototype.get.call(undefined,1)",
        "TypeError: Method Map.prototype.get called on incompatible receiver undefined",
    ),
    (
        "()=>new Map().get.call(5)",
        "TypeError: Method Map.prototype.get called on incompatible receiver 5",
    ),
    (
        "()=>Set.prototype.add.call([],1)",
        "TypeError: Method Set.prototype.add called on incompatible receiver [object Array]",
    ),
    (
        "()=>String.prototype.trim.call(undefined)",
        "TypeError: String.prototype.trim called on null or undefined",
    ),
    (
        "()=>Date.prototype.getTime.call({})",
        "TypeError: this is not a Date object.",
    ),
    (
        "()=>RegExp.prototype.exec.call({})",
        "TypeError: Method RegExp.prototype.exec called on incompatible receiver #<Object>",
    ),
    (
        "()=>Promise.prototype.then.call({})",
        "TypeError: Method Promise.prototype.then called on incompatible receiver #<Object>",
    ),
    (
        "()=>Function.prototype.toString.call({})",
        "TypeError: Function.prototype.toString requires that 'this' be a Function",
    ),
    (
        "()=>Function.prototype.call.call(5)",
        "TypeError: Function.prototype.call.call is not a function",
    ),
    (
        "()=>Reflect.ownKeys(5)",
        "TypeError: Reflect.ownKeys called on non-object",
    ),
    (
        "()=>Reflect.construct(5,[])",
        "TypeError: 5 is not a constructor",
    ),
    (
        "()=>Reflect.apply(5)",
        "TypeError: Function.prototype.apply was called on 5, which is a number and not a function",
    ),
    (
        "()=>new WeakMap().set(5,1)",
        "TypeError: Invalid value used as weak map key",
    ),
    (
        "()=>new WeakSet().add(5)",
        "TypeError: Invalid value used in weak set",
    ),
    ("()=>new WeakRef(5)", "TypeError: WeakRef: invalid target"),
    (
        "()=>new Proxy({},5)",
        "TypeError: Cannot create proxy with a non-object as target or handler",
    ),
    (
        "()=>new Proxy(5,{})",
        "TypeError: Cannot create proxy with a non-object as target or handler",
    ),
    (
        "()=>{let r=Proxy.revocable({},{});r.revoke();r.proxy.x}",
        "TypeError: Cannot perform 'get' on a proxy that has been revoked",
    ),
    ("()=>Symbol.keyFor(5)", "TypeError: 5 is not a symbol"),
    ("()=>new Symbol", "TypeError: Symbol is not a constructor"),
    (
        "()=>Symbol.prototype.toString.call(5)",
        "TypeError: Symbol.prototype.toString requires that 'this' be a Symbol",
    ),
    (
        "()=>Number.prototype.toString.call('a')",
        "TypeError: Number.prototype.toString requires that 'this' be a Number",
    ),
    (
        "()=>new BigInt(1)",
        "TypeError: BigInt is not a constructor",
    ),
    (
        "()=>'x'.localeCompare.call(null)",
        "TypeError: String.prototype.localeCompare called on null or undefined",
    ),
    (
        "()=>Array.prototype.flat.call(null)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    (
        "()=>[].at.call(undefined)",
        "TypeError: Cannot convert undefined or null to object",
    ),
    ("()=>[].flatMap(5)", "TypeError: number 5 is not a function"),
    (
        "()=>(function(){}).apply(null,5)",
        "TypeError: CreateListFromArrayLike called on non-object",
    ),
    (
        "()=>(function(){}).bind.call(5)",
        "TypeError: Bind must be called on a function",
    ),
    (
        "()=>structuredCloneX(1)",
        "ReferenceError: structuredCloneX is not defined",
    ),
    (
        "()=>{class A{#p=1;static g(o){return o.#p}};A.g({})}",
        "TypeError: Cannot read private member #p from an object whose class did not declare it",
    ),
    (
        "()=>{class A{#p=1;static g(o){o.#p=1}};A.g({})}",
        "TypeError: Cannot write private member #p to an object whose class did not declare it",
    ),
    (
        "()=>{class A{#p(){};static g(o){o.#p()}};A.g({})}",
        "TypeError: Receiver must be an instance of class A",
    ),
    (
        "()=>{class A{#p=1;static g(o){return #p in o}};A.g(5)}",
        "TypeError: Cannot use 'in' operator to search for '#p' in 5",
    ),
    (
        "()=>{class A{#p(){};s(){this.#p=1}};new A().s()}",
        "TypeError: Private method '#p' is not writable",
    ),
    (
        "()=>{let g=(function*(){g.next()})();g.next()}",
        "TypeError: Generator is already running",
    ),
    (
        "()=>{let g=(function*(){})();g.next.call({})}",
        "TypeError: Method [Generator].prototype.next called on incompatible receiver #<Object>",
    ),
    (
        "()=>{(function*(){yield*5})().next()}",
        "TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>{(function*(){yield*undefined})().next()}",
        "TypeError: undefined is not iterable (cannot read property Symbol(Symbol.iterator))",
    ),
    (
        "()=>new RegExp('(')",
        "SyntaxError: Invalid regular expression: /(/: Unterminated group",
    ),
    (
        "()=>new RegExp('a','zz')",
        "SyntaxError: Invalid flags supplied to RegExp constructor 'zz'",
    ),
    (
        "()=>new RegExp('[')",
        "SyntaxError: Invalid regular expression: /[/: Unterminated character class",
    ),
    (
        "()=>new RegExp('*')",
        "SyntaxError: Invalid regular expression: /*/: Nothing to repeat",
    ),
    (
        "()=>new RegExp('a**')",
        "SyntaxError: Invalid regular expression: /a**/: Nothing to repeat",
    ),
    (
        r#"()=>new RegExp('\\','u')"#,
        r#"SyntaxError: Invalid regular expression: /\/u: \ at end of pattern"#,
    ),
    ("()=>decodeURIComponent('%')", "URIError: URI malformed"),
    (
        r#"()=>encodeURIComponent('\ud800')"#,
        "URIError: URI malformed",
    ),
    ("()=>eval('(')", "SyntaxError: Unexpected end of input"),
    ("()=>eval('if(')", "SyntaxError: Unexpected end of input"),
    (
        r#"()=>eval("'x")"#,
        "SyntaxError: Invalid or unexpected token",
    ),
    (
        "()=>eval('return 1')",
        "SyntaxError: Illegal return statement",
    ),
    ("()=>eval('}')", "SyntaxError: Unexpected token '}'"),
    ("()=>eval('x=>{')", "SyntaxError: Unexpected end of input"),
    (
        "()=>eval('1=2')",
        "SyntaxError: Invalid left-hand side in assignment",
    ),
    (
        "()=>eval('const a')",
        "SyntaxError: Missing initializer in const declaration",
    ),
    ("()=>eval('for(;')", "SyntaxError: Unexpected end of input"),
    (
        "()=>eval('/x')",
        "SyntaxError: Invalid regular expression: missing /",
    ),
    (
        "()=>eval('let let=1')",
        "SyntaxError: let is disallowed as a lexically bound name",
    ),
    ("()=>eval('break')", "SyntaxError: Illegal break statement"),
    (
        "()=>eval('super.x')",
        "SyntaxError: 'super' keyword unexpected here",
    ),
    (
        "()=>eval('import.meta')",
        "SyntaxError: Cannot use 'import.meta' outside a module",
    ),
    ("()=>eval('@')", "SyntaxError: Invalid or unexpected token"),
    (
        r#"()=>eval('"use strict"; with(a){}')"#,
        "SyntaxError: Strict mode code may not include a with statement",
    ),
];

#[test]
fn messages_are_a_browsers() {
    let wrong: Vec<_> = CASES
        .iter()
        .filter_map(|&(code, message)| {
            let got = thrown(code);
            // The table writes a line break as `\\n`.
            (got.replace('\n', "\\n") != message).then(|| format!("{code}\n  {message}\n  {got}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_name_is_only_given_when_it_is_the_value() {
    // The last position may be of an earlier read, `o.b`.
    for code in [
        "()=>{let o={b:[1]},q=5;let a=o.b;let[c]=q}",
        "()=>{let o={b:[1]},q=5;for(const x of o.b){let[c]=q}}",
        "()=>{let o={b:[1]},q=5;let a=[...o.b];let[c]=q}",
        "()=>{let o={b:[1]},q=5;(([c])=>c)(q,o.b)}",
        "()=>{let o={b:[1]},q=5;return [...o.b,...q]}",
    ] {
        let message = thrown(code);
        assert!(
            message == "TypeError: q is not iterable"
                || message
                    == "TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))",
            "{code}: {message}"
        );
    }
    assert_eq!(
        thrown("()=>{(({a}=5)=>a)(null)}"),
        "TypeError: Cannot destructure property 'a' of 'object null' as it is null."
    );
}

#[test]
fn a_script_of_its_own_has_names_too() {
    assert_eq!(
        answer("var g = {}; try { g.patch() } catch (e) { e.message }"),
        "g.patch is not a function"
    );
    assert_eq!(
        answer("var g = {}; try { new g.Patch(1) } catch (e) { e.message }"),
        "g.Patch is not a constructor"
    );
    assert!(answer("missing; 1").starts_with("threw ReferenceError: missing is not defined\n"));
}

#[test]
fn a_name_after_letters_of_several_bytes() {
    let script = format!(
        "// {}\n(() => {{ const å = '{}'; let g = {{}}; try {{ å; g.patch() }} catch (e) {{ return e.message }} }})()",
        "\u{4e2d}".repeat(5000),
        "\u{1F600}".repeat(5000)
    );
    assert_eq!(answer(&script), "g.patch is not a function");
}

#[test]
fn every_kind_of_function_finds_its_text() {
    for code in [
        "function f() { g.patch() } f()",
        "async function f() { g.patch() } f().catch(e => { out = e.message })",
        "(() => { å; g.patch() })()",
        "(x => å + g.patch())(1)",
        "((x = g.patch()) => x)()",
        "({ m() { å; g.patch() } }).m()",
        "({ get m() { return g.patch() } }).m",
        "({ async *['m']() { g.patch() } }).m().next().catch(e => { out = e.message })",
        "new class { constructor() { g.patch() } }",
        "new class { m = g.patch() }",
        "new class { m = () => g.patch(); n = this.m() }",
        "class A { static m = g.patch() }",
        "class A { static { å; g.patch() } }",
        "new (class extends Object { constructor() { super(g.patch()) } })",
        "[...(function*() { yield g.patch() })()]",
        "eval(`å; g.patch()`)",
        "new Function(`a`, `å; g.patch()`)()",
    ] {
        for space in [
            "",
            "\n",
            "\n  /* å\u{1F600}\r\n */ ",
            "/*\u{1F600}*/\u{2028}",
        ] {
            let code = code.replace("å;", &format!("å;{space}"));
            let script = format!(
                "var out, å = 1, g = {{}};{space}try {{ {code} }} catch (e) {{ out = e.message }}"
            );
            let context = &mut Context::default();
            if let Err(error) = context.eval(Source::from_bytes(&script)) {
                panic!("{error} in {script}");
            }
            context.run_jobs().unwrap();
            let out = context.eval(Source::from_bytes("out")).unwrap();
            let out = out.to_string(context).unwrap().to_std_string_escaped();
            assert_eq!(out, "g.patch is not a function", "{script}");
        }
    }
}

#[test]
fn showing_a_value_runs_no_script() {
    let script = "(() => {
        let ran = 0;
        const run = () => ran++;
        const o = {
            get toString() { run(); }, get constructor() { run(); },
            get [Symbol.toStringTag]() { run(); }, get name() { run(); },
        };
        const p = new Proxy({}, { get: run, has: run, getPrototypeOf: run });
        for (const v of [o, p, Object.create(p), Object.create(o)]) {
            try { Object.defineProperty({}, 'a', { get: v }); } catch {}
            try { [1].map(v); } catch {}
            try { Object.freeze(Object.assign({}, { v })).v = 1; } catch {}
        }
        return ran;
    })()";
    assert_eq!(answer(script), "0");
}

#[test]
fn a_long_value_is_cut() {
    let script = "try { Object.create('x'.repeat(5000)) } catch (e) { e.message.length }";
    let length: usize = answer(script).parse().unwrap();
    assert!((1024..1200).contains(&length), "{length}");
}

#[test]
fn the_round_a_structure_takes() {
    assert_eq!(
        thrown("()=>{let r={},c=r;for(let i=0;i<6;i++)c=c['k'+i]={};c.z=r;JSON.stringify({r})}"),
        "TypeError: Converting circular structure to JSON
    --> starting at object with constructor 'Object'
    |     property 'k0' -> object with constructor 'Object'
    |     property 'k1' -> object with constructor 'Object'
    |     ...
    |     property 'k5' -> object with constructor 'Object'
    --- property 'z' closes the circle"
    );
}

#[test]
fn json_says_where_it_is_wrong() {
    let text = |padding: usize| format!("[{}x{}]", " ".repeat(padding), " ".repeat(30));
    for (text, message) in [
        (
            text(2),
            r#"Unexpected token 'x', "[  x         "... is not valid JSON"#,
        ),
        (
            text(12),
            r#"Unexpected token 'x', ..."          x         "... is not valid JSON"#,
        ),
        (
            "[1,2,}".into(),
            r#"Unexpected token '}', "[1,2,}" is not valid JSON"#,
        ),
        (
            "[truex]".into(),
            "Expected ',' or ']' after array element in JSON at position 5 (line 1 column 6)",
        ),
        (
            r#"{"a":truex}"#.into(),
            "Expected ',' or '}' after property value in JSON at position 9 (line 1 column 10)",
        ),
        (
            "true1".into(),
            "Unexpected non-whitespace character after JSON at position 4 (line 1 column 5)",
        ),
        (
            r#"{"a":1, }"#.into(),
            "Expected double-quoted property name in JSON at position 8 (line 1 column 9)",
        ),
    ] {
        let script = format!("try {{ JSON.parse({text:?}) }} catch (e) {{ e.message }}");
        assert_eq!(answer(&script), message, "{text}");
    }
}
