//! The resolving functions of a promise, which have no properties until one
//! is looked at, and the promises `then` returns, which are their own
//! reaction records.
//!
//! Run with `--features gc-stress` this also checks the roots.

use quickjs_oxide::engine::api::core::{Context, Runtime, Value};
use quickjs_oxide_host::SystemHost;

fn answer(context: &Context, source: &str) -> String {
    match context.eval(source) {
        Ok(Value::String(text)) => text.to_utf8_lossy().to_string(),
        result => panic!("{source}: {result:?}"),
    }
}

/// Runs `source` and its jobs, then answers with the global `answer`.
fn after_jobs(source: &str) -> String {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    context.eval(source).expect("the script");
    runtime.run_jobs().expect("its jobs");
    answer(&context, "String(answer)")
}

/// A collection at every allocation does with less.
const fn times(all: usize, stressed: usize) -> usize {
    if cfg!(feature = "gc-stress") {
        stressed
    } else {
        all
    }
}

#[test]
fn scripts_see_what_v8_shows_them() {
    let answer = after_jobs(include_str!("promise_records/records.js"));
    let expected = include_str!("promise_records/records.txt");
    for (line, (ours, theirs)) in answer.lines().zip(expected.lines()).enumerate() {
        assert_eq!(ours, theirs, "line {}", line + 1);
    }
    assert_eq!(answer.lines().count(), expected.lines().count());
}

/// Functions and handlers live as long as something can call them, and
/// collections in between change nothing.
#[test]
fn records_survive_collections() {
    let source = "var answer = [], kept = [], garbage = () => {
            let list; for (let i = 0; i < 3000; i++) list = { list, i }; return i => i };
        for (let i = 0; i < 40; i++) {
            let settle;
            const p = new Promise((resolve, reject) => { settle = i % 2 ? resolve : reject });
            kept.push(settle);
            p.then(v => { garbage(); return 'r' + v }, e => { garbage(); throw 'j' + e })
                .then(null, e => e + '!').then(v => answer.push(v));
        }
        garbage();
        kept.forEach((settle, i) => { garbage(); settle(i); settle('again') });";
    let mut expected: Vec<String> = (0..40)
        .map(|i| match i % 2 {
            0 => format!("j{i}!"),
            _ => format!("r{i}"),
        })
        .collect();
    let source = source.replace("3000", &times(3000, 3).to_string());
    let mut found: Vec<String> = after_jobs(&source).split(',').map(Into::into).collect();
    found.sort();
    expected.sort();
    assert_eq!(found, expected);
}

/// More turns than the flags have room to number in one go would need two
/// billion jobs; some thousands show that the turns are told apart.
#[test]
fn a_promise_passed_through_many_thenables_settles_once() {
    let source = "var answer = 0, used = [], left = 2000;
        const next = () => ({ then(resolve, reject) {
            used.push(resolve, reject);
            for (const old of used.slice(0, -2).slice(-6)) old('old');
            resolve(left-- ? next() : 'end');
            reject('late');
        } });
        new Promise(resolve => resolve(next())).then(v => { answer = v + used.length });";
    let turns = times(2000, 60);
    let source = source.replace("2000", &turns.to_string());
    assert_eq!(after_jobs(&source), format!("end{}", 2 * (turns + 1)));
}
