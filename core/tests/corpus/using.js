// `using` and `await using` declarations.
var log = [];
function res(name, fail) {
  return {
    [Symbol.dispose]() {
      log.push("-" + name);
      if (fail) throw new Error("dispose " + name);
    },
  };
}
function ares(name, fail) {
  return {
    async [Symbol.asyncDispose]() {
      log.push("+" + name);
      await null;
      log.push("-" + name);
      if (fail) throw new Error("dispose " + name);
    },
  };
}
function show(label) {
  print(label, log.join(" "));
  log = [];
}
function describe(e) {
  if (e instanceof SuppressedError) {
    return "Suppressed(" + describe(e.error) + ", " + describe(e.suppressed) + ")";
  }
  return e instanceof Error ? e.message : String(e);
}

// Blocks dispose in reverse order, after the last statement.
{
  using a = res("a"), b = res("b");
  using n = null, u = undefined;
  log.push("body");
}
show("block:");

// Return takes the value first.
function early() {
  using a = res("a");
  let x = "value";
  try {
    return x;
  } finally {
    x = "changed";
    log.push("finally");
  }
}
print(early(), log.join(" "));
log = [];

// Break and continue leave the scope.
for (let i = 0; i < 3; i++) {
  using a = res("i" + i);
  if (i === 0) continue;
  if (i === 1) {
    using b = res("inner");
    break;
  }
}
show("jumps:");
outer: {
  using a = res("a");
  {
    using b = res("b");
    break outer;
  }
}
show("label:");

// A throw stays the completion; disposal errors pile up around it.
try {
  using a = res("a", true), b = res("b", true);
  throw new Error("body");
} catch (e) {
  show("throw: " + describe(e) + ";");
}
try {
  using a = res("a", true);
} catch (e) {
  show("normal: " + describe(e) + ";");
}

// A failing declaration disposes what came before it.
try {
  using a = res("a"), b = 1;
} catch (e) {
  show("not an object: " + e.constructor.name + ";");
}
try {
  using a = res("a"), b = {};
} catch (e) {
  show("no method: " + e.constructor.name + ";");
}
try {
  using a = a;
} catch (e) {
  print("dead zone:", e.constructor.name);
}

// The binding is constant.
try {
  using a = res("a");
  a = null;
} catch (e) {
  show("assign: " + e.constructor.name + ";");
}

// Closures, catch blocks, switch blocks and static blocks.
try {
  throw 1;
} catch (e) {
  using a = res("catch" + e);
}
switch (1) {
  case 1: {
    using a = res("case");
  }
}
class C {
  static {
    using a = res("static");
  }
}
show("places:");

// Every iteration of a for-of has its own resource.
for (using x of [res("1"), res("2"), res("3")]) {
  log.push("body");
  if (log.length > 2) break;
  continue;
}
show("for-of:");
const closures = [];
for (using x of [res("p"), res("q")]) closures.push(() => x);
print(closures.length, closures[0] !== closures[1]);
log = [];
try {
  for (using x of { [Symbol.iterator]() {
    return {
      next: () => ({ value: res("v", true), done: false }),
      return() { log.push("return"); return {}; },
    };
  } }) {}
} catch (e) {
  show("for-of error: " + describe(e) + ";");
}

// A classic for head lives for the whole loop.
for (using x = res("head"), y = res("second"); log.length < 3; ) log.push("turn");
show("for:");

// Generators dispose when they finish or are returned from.
function* gen() {
  using a = res("gen");
  yield 1;
  yield 2;
}
const g = gen();
g.next();
log.push("suspended");
g.return();
show("generator:");

// `using` remains an identifier.
var using = [[1]], x = 0;
print(using[0][0], typeof using);
using
x = 2;
for (using of [1]) x = using;
for (using in { k: 1 }) x = using;
print(using, x);
for (using; false; ) {}
for (using = 0; using < 2; using++) {}
for (var using of [7]) {}
print(using);

async function main() {
  {
    await using a = ares("a"), b = ares("b");
    using c = res("c");
    log.push("body");
  }
  show("await using:");

  // `null` still awaits.
  const order = [];
  Promise.resolve().then(() => order.push("job"));
  {
    await using n = null;
  }
  order.push("after");
  print("null:", order.join(" "));

  // A sync disposer of an `await using` is not awaited.
  {
    await using a = {
      [Symbol.dispose]() {
        log.push("sync");
        return new Promise(() => {});
      },
    };
  }
  show("fallback:");

  try {
    await using a = ares("a", true), b = ares("b", true);
    throw new Error("body");
  } catch (e) {
    show("rejected: " + describe(e) + ";");
  }

  const returned = await (async () => {
    await using a = ares("ret");
    return Promise.resolve("value");
  })();
  show("return " + returned + ":");

  for (let i = 0; i < 2; i++) {
    await using a = ares("loop" + i);
    if (i === 0) continue;
    break;
  }
  show("loop:");

  for (await using x of [ares("1"), ares("2")]) log.push("body");
  show("for await using:");
  for await (using x of [Promise.resolve(res("s"))]) log.push("body");
  show("for-await using:");
  for await (await using x of [ares("t")]) log.push("body");
  show("for-await await using:");
  for (await using x = ares("h"), y = null; log.length < 1; ) log.push("turn");
  show("for head:");

  async function* agen() {
    await using a = ares("agen");
    yield 1;
  }
  const it = agen();
  await it.next();
  await it.return();
  show("async generator:");
}
main().then(() => print("done"), (e) => print("failed", describe(e)));
