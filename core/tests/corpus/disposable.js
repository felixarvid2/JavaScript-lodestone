// DisposableStack, AsyncDisposableStack, SuppressedError and the iterator
// prototypes' disposers.
var log = [];
function boom(x) { return function () { log.push("boom " + x); throw x; }; }
var stack = new DisposableStack();
var resource = { [Symbol.dispose]() { log.push("use " + this.id); }, id: 1 };
stack.use(resource);
stack.adopt("a", function (v) { log.push("adopt " + v); });
stack.defer(function () { log.push("defer"); });
var moved = stack.move();
log.push(stack.disposed + " " + moved.disposed);
moved[Symbol.dispose]();
moved.dispose();
var failing = new DisposableStack();
failing.defer(boom("x"));
failing.defer(boom("y"));
try { failing.dispose(); } catch (e) {
  log.push(e.name + " " + (e instanceof Error) + " " + e.error + " " + e.suppressed);
}
log.push(new SuppressedError(1, 2, "m").message);
[1].values()[Symbol.dispose]();
var asyncStack = new AsyncDisposableStack();
asyncStack.use({ async [Symbol.asyncDispose]() { log.push("async use"); } });
asyncStack.use({ [Symbol.dispose]() { log.push("sync fallback"); return new Promise(function () {}); } });
asyncStack.use(null);
asyncStack.defer(boom("z"));
asyncStack.adopt(2, function (v) { log.push("async adopt " + v); });
asyncStack.disposeAsync().then(
  function () { log.push("resolved"); },
  function (e) { log.push("rejected " + e); print(log.join("\n")); });
Promise.resolve().then(function () { log.push("tick 1"); })
  .then(function () { log.push("tick 2"); })
  .then(function () { log.push("tick 3"); });
log.push("sync end " + asyncStack.disposed);
