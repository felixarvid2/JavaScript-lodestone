// `Error.prototype.stack`, `Error.captureStackTrace`, `Error.stackTraceLimit`
// and the lines of callers that entered the engine again.
var desc = Object.getOwnPropertyDescriptor(Error.prototype, 'stack');
var get = desc.get, set = desc.set;
print(get.name, set.name, desc.enumerable, desc.configurable);
var e = new TypeError('x');
print(Object.getOwnPropertyNames(e).join(), typeof e.stack, delete e.stack, typeof e.stack);
print(get.call({}), get.call(Error.prototype), get.call(new Proxy(e, {})), Error.isError(e));
try { get.call(1); } catch (x) { print(x.name); }
var u = new Error('u'); u.stack = undefined; print(Object.keys(u).length, 'stack' in u, u.stack);
try { set.call(Error.prototype, ''); } catch (x) { print(x.name); }
e.stack = 'mine';
print(e.stack, Object.keys(e).join(), get.call(e) !== 'mine');

// The names of the frames a text lists, and the places of those that have one.
function frames(stack) {
    return stack.split('\n').filter(function (line) { return /^    at /.test(line); });
}
function names(stack) {
    return frames(stack).map(function (line) {
        return line.trim().split(' ')[1];
    }).join(' ');
}
function placed(stack) {
    return frames(stack).map(function (line) {
        return /:\d+:\d+\)$/.test(line) || /\(native\)$/.test(line);
    }).every(Boolean);
}
var seen;
function here() { seen = new Error().stack; return 1; }
var probes = {
    getter: function () { return { get p() { here(); return 1; } }.p; },
    computed: function () { var k = 'p'; return { get p() { return here(); } }[k]; },
    setter: function () { ({ set p(v) { here(); } }).p = 1; },
    hasInstance: function () { return 1 instanceof { [Symbol.hasInstance]: here }; },
    iterate: function () { for (var v of { [Symbol.iterator]() { here(); return [][Symbol.iterator](); } }); },
    destructure: function () { var [a] = { [Symbol.iterator]() { here(); return [][Symbol.iterator](); } }; },
    plus: function () { return '' + { toString: function () { here(); return ''; } }; },
    template: function () { return `${{ toString: function () { here(); return ''; } }}`; },
    superProperty: function () {
        class A { get p() { return here(); } }
        new (class extends A { q() { return super.p; } })().q();
    },
    spread: function () { return [...{ [Symbol.iterator]() { here(); return [][Symbol.iterator](); } }]; },
};
for (var name in probes) {
    seen = '';
    probes[name]();
    print(name, seen !== '' && placed(seen));
}

function outer() { return inner(); }
function inner() { var o = {}; Error.captureStackTrace(o); return o; }
var o = outer();
var d = Object.getOwnPropertyDescriptor(o, 'stack');
print(names(o.stack), d.writable, d.enumerable, d.configurable);
function below() { var o = {}; Error.captureStackTrace(o, below); return o.stack; }
function caller() { return below(); }
print(names(caller()), JSON.stringify((function () { var o = {}; Error.captureStackTrace(o, probes.plus); return o.stack; })()));
class Custom extends Error {
    constructor() { super('m'); Error.captureStackTrace(this, Custom); }
}
function make() { return new Custom(); }
var made = make();
print(names(made.stack), made.hasOwnProperty('stack'));
try { Error.captureStackTrace(1); } catch (x) { print(x.name); }
try { Error.captureStackTrace(Object.preventExtensions({})); } catch (x) { print(x.name); }

print(typeof Error.stackTraceLimit, Error.stackTraceLimit);
function deep(n) { return n ? deep(n - 1) : new Error().stack; }
function count() { return frames(deep(100)).length; }
print(count());
Error.stackTraceLimit = 3; print(count(), names(deep(5)));
Error.stackTraceLimit = 0; print(JSON.stringify(new Error().stack));
Error.stackTraceLimit = Infinity; print(count() > 100);
Error.stackTraceLimit = 'no'; print(count());
delete Error.stackTraceLimit; print(count());
