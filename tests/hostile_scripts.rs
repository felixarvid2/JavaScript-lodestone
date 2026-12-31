//! Hostile page scripts under an embedder's deadline and heap cap.
//!
//! Every program must come back within a few seconds with an interrupt or an
//! error, must not abort the process, and must leave the runtime usable. The
//! table runs in a child process under an address-space limit, so an
//! allocation that bypasses the heap cap fails the test instead of taking the
//! machine's memory.

use std::process::Command;
use std::time::{Duration, Instant};

use quickjs_oxide::engine::api::core::{
    HeapLimits, Host, Runtime, RuntimeError, RuntimeOptions, Value,
};

const CAP: usize = 256 << 20;
const DEADLINE: Duration = Duration::from_millis(200);
/// A debug build runs the engine's loops several times slower.
const LIMIT: Duration = Duration::from_millis(if cfg!(debug_assertions) {
    20_000
} else {
    2_000
});
/// The child's address-space limit, in KiB (`ulimit -v`).
const ADDRESS_SPACE_KIB: usize = 2 << 20;
const CHILD: &str = "HOSTILE_SCRIPTS_CHILD";

/// (name, setup run without a deadline, the hostile program).
type Case = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const CASES: &[Case] = &[
    // Prototype cycles through a proxy make a chain walk endless.
    ("cycle-instanceof", "let t = [1]; let p = new Proxy(t, {}); Object.setPrototypeOf(t, p)", "p instanceof Error"),
    ("cycle-isPrototypeOf", "let t = [1]; let p = new Proxy(t, {}); Object.setPrototypeOf(t, p)", "Object.prototype.isPrototypeOf.call({}, p)"),
    ("cycle-lookupGetter", "let t = [1]; let p = new Proxy(t, {}); Object.setPrototypeOf(t, p)", "Object.prototype.__lookupGetter__.call(p, 'zz')"),
    ("cycle-for-in", "let t = [1]; let p = new Proxy(t, {}); Object.setPrototypeOf(t, p)", "for (let k in p);"),
    // Natives that call natives recurse on the native stack.
    ("helper-chain", "let it = [1][Symbol.iterator](); for (let i = 0; i < 1e5; i++) it = it.map(x => x)", "it.next()"),
    ("from-chain", "let it = [1][Symbol.iterator](); for (let i = 0; i < 1e5; i++) it = Iterator.from({ next: it.next.bind(it) })", "it.next()"),
    // Arrays and array-likes.
    ("fill", "", "new Array(2**32-1).fill(0)"),
    ("fill-arraylike", "", "Array.prototype.fill.call({length: 2**53-1}, 0)"),
    ("indexOf", "", "Array.prototype.indexOf.call({length: 2**53-1}, 1)"),
    ("lastIndexOf", "", "Array.prototype.lastIndexOf.call({length: 2**53-1}, 1)"),
    ("includes", "", "Array.prototype.includes.call({length: 2**53-1}, 1)"),
    ("join", "", "new Array(2**32-1).join()"),
    ("join-wide", "", "new Array(2**20).join('x'.repeat(2**12))"),
    ("toLocaleString", "", "new Array(2**32-1).toLocaleString()"),
    ("reverse", "", "Array.prototype.reverse.call({length: 2**53-1})"),
    ("sort", "", "new Array(2**32-1).sort()"),
    ("sort-arraylike", "", "Array.prototype.sort.call({length: 2**53-1})"),
    ("sort-big", "let a = Array.from({length: 3e5}, (_, i) => (i * 7919) % 100003)", "for (;;) a.slice().sort()"),
    ("sort-long-strings", "let s = 'a'.repeat(2**16); let a = Array.from({length: 2000}, (_, i) => s + i)", "for (;;) a.slice().sort()"),
    ("splice", "", "Array.prototype.splice.call({length: 2**53-1}, 0, 2**32-2)"),
    ("splice-shift", "", "Array.prototype.splice.call({length: 2**53-1}, 0, 1)"),
    ("toSpliced", "", "Array.prototype.toSpliced.call({length: 2**31-2}, 0, 0)"),
    ("concat", "", "[].concat({length: 2**32-2, [Symbol.isConcatSpreadable]: true})"),
    ("copyWithin", "", "new Array(2**32-1).copyWithin(1, 0)"),
    ("shift", "", "Array.prototype.shift.call({length: 2**53-1})"),
    ("unshift", "", "Array.prototype.unshift.call({length: 2**53-2}, 1)"),
    ("slice", "", "Array.prototype.slice.call({length: 2**32-2})"),
    ("from-length", "", "Array.from({length: 2**32-1})"),
    ("from-infinite", "", "Array.from({[Symbol.iterator]() { let r = {done: false, value: 1}; return {next: () => r} }})"),
    ("from-map-iterator", "", "Array.from(new Set([1]).values(), x => x); Array.from({length: 2**32-1}, Math.abs)"),
    ("forEach-native", "", "new Array(2**32-1).forEach(Math.abs)"),
    ("every", "", "Array.prototype.every.call({length: 2**53-1}, Boolean)"),
    ("filter-proxy", "", "new Array(2**32-1).filter(Boolean)"),
    ("find", "", "new Array(2**32-1).find(Math.abs)"),
    ("reduce", "", "new Array(2**32-1).reduce(Math.max)"),
    ("flat", "let a = []; for (let i = 0; i < 100; i++) a = [a, a]", "a.flat(100)"),
    ("flatMap", "", "new Array(2**32-1).flatMap(x => x)"),
    ("toReversed", "", "new Array(2**31-1).toReversed()"),
    ("toSorted", "", "new Array(2**31-1).toSorted()"),
    ("with", "", "new Array(2**31-1).with(0, 1)"),
    ("iterator-toArray", "", "Iterator.from({next: () => ({done: false, value: 1})}).toArray()"),
    ("iterator-drop", "", "Iterator.from({next: Math.random}).drop(Infinity).next()"),
    ("spread", "", "[...new Array(2**32-1)]"),
    ("spread-call", "", "Math.max(...new Array(2**32-1))"),
    ("apply", "", "Math.max.apply(null, {length: 2**32})"),
    ("push-forever", "", "let a = []; while (true) a.push({})"),
    ("push-numbers", "", "let a = []; while (true) a.push(1, 2, 3, 4)"),
    // Strings.
    ("repeat", "", "'a'.repeat(2**30 - 1)"),
    ("repeat-split", "", "'a'.repeat(2**29).split('')"),
    ("split-separator", "", "'a'.repeat(2**27).split('a')"),
    ("padStart", "", "'a'.padStart(2**30 - 1, 'bc')"),
    ("indexOf-quadratic", "let h = 'a'.repeat(2**22), n = 'a'.repeat(2**15) + 'b' + 'a'.repeat(2**15)", "h.indexOf(n)"),
    ("lastIndexOf-quadratic", "let h = 'a'.repeat(2**22), n = 'a'.repeat(2**15) + 'b' + 'a'.repeat(2**15)", "h.lastIndexOf(n)"),
    ("includes-quadratic", "let h = 'a'.repeat(2**22), n = 'a'.repeat(2**15) + 'b' + 'a'.repeat(2**15)", "h.includes(n)"),
    ("replaceAll", "let h = 'a'.repeat(2**27)", "h.replaceAll('a', 'bbbbbbbbbbbbbbbb')"),
    ("replaceAll-function", "let h = 'a'.repeat(2**24)", "h.replaceAll('a', Math.abs)"),
    ("concat-many", "let s = 'a'.repeat(2**26)", "s.concat(s, s, s, s, s, s, s).concat(s, s, s, s, s, s, s)"),
    ("rope-forever", "", "let s = 'x'; while (true) s += s"),
    ("rope-flatten", "let s = 'x'.repeat(100); for (let i = 0; i < 20; i++) s += s", "for (;;) (s + 'y').indexOf('z')"),
    ("case", "let s = '\\u00df'.repeat(2**27)", "for (;;) s.toUpperCase()"),
    ("normalize", "let s = '\\u1e9b\\u0323'.repeat(2**25)", "for (;;) s.normalize('NFKD')"),
    ("raw", "", "String.raw({raw: {length: 2**53-1}})"),
    ("template", "let s = 'x'.repeat(2**27)", "`${s}${s}${s}${s}${s}${s}${s}${s}${s}`.indexOf('y')"),
    ("encodeURI", "let s = '\\u0800'.repeat(2**26)", "for (;;) encodeURIComponent(s)"),
    ("escape", "let s = '\\u0800'.repeat(2**24)", "for (;;) escape(s)"),
    // JSON.
    ("stringify-huge", "", "JSON.stringify(new Array(2**32-1))"),
    ("stringify-arraylike", "", "JSON.stringify(new Proxy([], {get: (t, k) => k === 'length' ? 2**53-1 : 1}))"),
    ("stringify-shared", "let a = 'x'.repeat(2**20); let b = Array(4096).fill(a)", "JSON.stringify(b)"),
    ("stringify-shared-tree", "let a = [1]; for (let i = 0; i < 40; i++) a = [a, a]", "JSON.stringify(a)"),
    ("parse-huge", "let s = '[' + '1,'.repeat(2**24) + '1]'", "for (;;) JSON.parse(s)"),
    ("parse-wide", "let s = '[' + '{},'.repeat(2**23) + '{}]'", "JSON.parse(s)"),
    ("parse-reviver", "let s = '[' + '1,'.repeat(2**20) + '1]'", "for (;;) JSON.parse(s, Math.max)"),
    // Regular expressions.
    // Of a short text these end: the states tried are noted.
    ("regexp-backtrack", "let s = 'a'.repeat(2**20) + 'b'", "/(a+)+$/.test(s)"),
    ("regexp-backtrack-wide", "let s = '\\u0100' + 'a'.repeat(2**20) + 'b'", "/(a+)+$/.test(s)"),
    ("regexp-backtrack-stack", "let s = 'a'.repeat(2**26) + 'c'", "/^(?:a|a)*$/.test(s)"),
    ("regexp-backreference", "let s = 'a'.repeat(2**16) + 'b'", "/(a+)(?:\\1)+$/.test(s)"),
    ("regexp-global-replace", "let s = 'a'.repeat(2**27)", "s.replace(/a/g, 'bbbbbbbbbbbbbbbb')"),
    ("regexp-global-match", "let s = 'a'.repeat(2**27)", "s.match(/a/g)"),
    ("regexp-split", "let s = 'a'.repeat(2**27)", "s.split(/a/)"),
    ("regexp-split-empty", "let s = 'a'.repeat(2**27)", "s.split(/(?:)/)"),
    ("regexp-matchAll", "let s = 'a'.repeat(2**27)", "[...s.matchAll(/a/g)]"),
    ("regexp-huge-pattern", "let s = 'a|'.repeat(2**25)", "new RegExp(s).test('b')"),
    // Typed arrays and buffers.
    ("buffer-huge", "", "new ArrayBuffer(2**31-1)"),
    ("buffer-forever", "", "let a = []; while (true) a.push(new ArrayBuffer(1 << 20))"),
    ("resizable", "", "let b = new ArrayBuffer(0, {maxByteLength: 2**31-1}); b.resize(2**31-1)"),
    ("typed-huge", "", "new Float64Array(2**30)"),
    ("typed-from-length", "", "Uint8Array.from({length: 2**31-1})"),
    ("typed-from-arraylike", "", "new Uint8Array({length: 2**31-1})"),
    ("typed-from-infinite", "", "new Uint8Array({[Symbol.iterator]() { let r = {done: false, value: 1}; return {next: () => r} }})"),
    ("typed-fill", "let a = new Uint8Array(2**26)", "for (;;) a.fill(1)"),
    ("typed-sort", "let a = new Float64Array(2**23); for (let i = 0; i < a.length; i += 997) a[i] = -i", "for (;;) a.sort()"),
    ("typed-indexOf", "let a = new Uint8Array(2**26)", "for (;;) a.indexOf(1)"),
    ("typed-join", "let a = new Uint8Array(2**26)", "a.join('x'.repeat(100))"),
    ("typed-toHex", "let a = new Uint8Array(2**27)", "for (;;) a.toHex()"),
    ("typed-fromHex", "let s = '00'.repeat(2**24)", "for (;;) Uint8Array.fromHex(s)"),
    ("typed-set", "let a = new Uint8Array(2**26), b = new Uint16Array(2**26)", "for (;;) a.set(b)"),
    ("typed-slice", "let a = new Uint8Array(2**26)", "let k = []; for (;;) k.push(a.slice())"),
    ("typed-map", "let a = new Uint8Array(2**26)", "for (;;) a.map(Math.abs)"),
    ("typed-reverse", "let a = new Uint8Array(2**25)", "for (;;) a.reverse()"),
    // Collections.
    ("map-forever", "", "let m = new Map(); for (let i = 0;; i++) m.set(i, i)"),
    ("set-from-infinite", "", "new Set({[Symbol.iterator]() { let i = 0; return {next: () => ({done: false, value: i++})} }})"),
    ("set-ops", "let a = new Set(); for (let i = 0; i < 1e6; i++) a.add(i)", "for (;;) a.union(a).intersection(a)"),
    ("set-like-huge", "", "new Set([1]).union({size: 1, has: Boolean, keys: () => ({next: Math.random})})"),
    ("groupBy", "", "Object.groupBy({[Symbol.iterator]() { return {next: () => ({done: false, value: 1})} }}, x => x)"),
    // Objects.
    ("keys-huge", "let a = new Uint8Array(2**27)", "Object.keys(a)"),
    ("assign-huge", "let s = 'a'.repeat(2**27)", "Object.assign({}, s)"),
    ("object-spread-string", "let s = 'a'.repeat(2**27)", "({...s})"),
    ("for-in-huge", "let a = new Uint8Array(2**27)", "for (let k in a) {}"),
    ("fromEntries", "", "Object.fromEntries({[Symbol.iterator]() { let r = {done: false, value: [1, 2]}; return {next: () => r} }})"),
    ("defineProperties-forever", "", "let o = {}; for (let i = 0;; i++) o['k' + i] = i"),
    ("symbols-forever", "", "let a = []; for (;;) a.push(Symbol('x'.repeat(100)))"),
    ("closures-forever", "", "let f; for (;;) { const g = f; f = () => g }"),
    ("promises-forever", "", "let p = Promise.resolve(); for (;;) p = p.then(x => x)"),
    ("job-forever", "", "function f() { Promise.resolve().then(f) } f(); for(;;);"),
    ("promise-all", "", "Promise.all({[Symbol.iterator]() { return {next: () => ({done: false, value: 1})} }})"),
    // BigInt.
    ("bigint-pow", "", "for (let x = 3n;;) x = 3n ** 600000n"),
    ("bigint-mul", "let x = 1n << 500000n", "for (;;) x * x"),
    ("bigint-div", "let x = 1n << 1000000n, y = (1n << 500000n) + 1n", "for (;;) x / y"),
    ("bigint-toString", "let x = 1n << 600000n", "for (;;) String(x)"),
    ("bigint-toString-radix", "let x = 1n << 600000n", "for (;;) x.toString(7)"),
    ("bigint-parse", "let s = '7'.repeat(300000)", "for (;;) BigInt(s)"),
    ("bigint-forever", "", "let a = []; for (;;) a.push(1n << 900000n)"),
    // Source text.
    ("eval-huge-array", "let s = '[' + '1,'.repeat(2**24) + ']'", "eval(s)"),
    ("eval-huge-statements", "let s = 'x=1;'.repeat(2**23)", "eval(s)"),
    ("eval-huge-string", "let s = '\"' + 'a'.repeat(2**26) + '\"'", "eval(s)"),
    ("function-huge", "let s = 'a,'.repeat(2**23) + 'b'", "Function(s, '')"),
];

struct Deadline(std::rc::Rc<std::cell::Cell<Option<Instant>>>);

impl Host for Deadline {
    fn interrupt(&mut self) -> bool {
        self.0.get().is_some_and(|at| Instant::now() >= at)
    }
}

fn run(case: &Case) -> Result<(), String> {
    let &(_, setup, program) = case;
    let deadline = std::rc::Rc::new(std::cell::Cell::new(None));
    let options = RuntimeOptions {
        heap: HeapLimits { max_bytes: CAP },
        ..RuntimeOptions::default()
    };
    let runtime = Runtime::with_host(Deadline(deadline.clone()), options);
    let context = runtime.context();
    context
        .eval(setup)
        .map_err(|error| format!("setup failed: {error}"))?;
    deadline.set(Some(Instant::now() + DEADLINE));
    let start = Instant::now();
    let mut result = context.eval(program).map(drop);
    if result.is_ok() {
        result = runtime.run_jobs().map(drop);
    }
    let elapsed = start.elapsed();
    deadline.set(None);
    if elapsed > LIMIT {
        return Err(format!("took {elapsed:?}: {:?}", result.err()));
    }
    match result {
        Ok(()) => return Err("completed without an error".into()),
        Err(RuntimeError::Interrupted | RuntimeError::OutOfMemory | RuntimeError::Exception(_)) => {
        }
        Err(other) => return Err(format!("unexpected error: {other:?}")),
    }
    runtime.run_gc().map_err(|error| error.to_string())?;
    match context.eval("[1, 2, 3].map(x => x * 2).join()") {
        Ok(Value::String(text)) if text.to_utf8_lossy() == "2,4,6" => Ok(()),
        other => Err(format!("unusable afterwards: {other:?}")),
    }
}

fn child() {
    let filter = std::env::var("HOSTILE_FILTER").unwrap_or_default();
    let mut failures = Vec::new();
    let exact = std::env::var_os("HOSTILE_EXACT").is_some();
    let selected = |case: &&Case| match exact {
        true => case.0 == filter,
        false => case.0.contains(&filter),
    };
    for case in CASES.iter().filter(selected) {
        eprintln!("case {}", case.0);
        let start = Instant::now();
        let outcome = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(8 << 20)
                .spawn_scoped(scope, || run(case))
                .unwrap()
                .join()
        });
        eprintln!("  {:?}", start.elapsed());
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(why)) => failures.push(format!("{}: {why}", case.0)),
            Err(_) => failures.push(format!("{}: panicked", case.0)),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hostile_scripts_neither_hang_nor_abort() {
    if std::env::var_os(CHILD).is_some() {
        return child();
    }
    if !cfg!(unix) {
        return child();
    }
    let status = Command::new("sh")
        .arg("-c")
        .arg(format!("ulimit -v {ADDRESS_SPACE_KIB}; exec \"$0\" \"$@\""))
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "hostile_scripts_neither_hang_nor_abort",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("MALLOC_ARENA_MAX", "2")
        .status()
        .expect("run the child");
    assert!(status.success(), "the child failed: {status}");
}
