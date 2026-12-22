//! The searches of `String.prototype` against plain ones written in
//! JavaScript, over narrow, wide and joined strings.

use quickjs_oxide::engine::api::core::{Runtime, Value};
use quickjs_oxide_host::SystemHost;

/// `check(actual, expected, …what)` throws when the two differ.
const PRELUDE: &str = r#"
function check(actual, expected, ...what) {
    actual = JSON.stringify(actual); expected = JSON.stringify(expected);
    if (actual !== expected) throw new Error(what.join(' ') + ': ' + actual + ' for ' + expected);
}
function at(text, needle, place) {
    for (let i = 0; i < needle.length; i++)
        if (text.charCodeAt(place + i) !== needle.charCodeAt(i)) return false;
    return place >= 0 && place + needle.length <= text.length;
}
function first(text, needle, from) {
    for (let i = from; i <= text.length - needle.length; i++) if (at(text, needle, i)) return i;
    return -1;
}
function last(text, needle, from) {
    for (let i = Math.min(from, text.length - needle.length); i >= 0; i--) if (at(text, needle, i)) return i;
    return -1;
}
let seed = 7;
function random(below) { seed = (seed * 1103515245 + 12345) % 2147483648; return Math.floor(seed / 65536) % below; }
function letters(length, set) { let text = ''; for (let i = 0; i < length; i++) text += set[random(set.length)]; return text; }
"#;

fn run(source: &str) {
    let runtime = Runtime::new_with_host_services(SystemHost::default());
    let context = runtime.new_context().expect("create context");
    let program = format!("{PRELUDE}try {{ {source} 'passed' }} catch (error) {{ String(error) }}");
    match context.eval(&program) {
        Ok(Value::String(value)) => assert_eq!(value.to_utf8_lossy(), "passed"),
        Ok(other) => panic!("not a string: {other:?}"),
        Err(error) => panic!("evaluation failed: {error}"),
    }
}

#[test]
fn searches_agree_with_plain_ones() {
    run(r#"
        const sets = ['ab', 'abcdefgh', 'ab\u0101', '\u0161\u0162a', 'a\xe9'];
        for (let round = 0; round < 3000; round++) {
            const text = letters(random(random(4) ? 20 : 150), sets[random(sets.length)]);
            const needle = random(3) ? letters(random(4), sets[random(sets.length)])
                : text.slice(random(text.length), text.length - random(4));
            const from = random(text.length + 3);
            check(text.indexOf(needle), first(text, needle, 0), 'indexOf', text, needle);
            check(text.indexOf(needle, from), needle ? first(text, needle, from) : Math.min(from, text.length), 'from', text, needle, from);
            check(text.lastIndexOf(needle), last(text, needle, text.length), 'last', text, needle);
            check(text.lastIndexOf(needle, from), last(text, needle, from), 'last from', text, needle, from);
            check(text.includes(needle), first(text, needle, 0) >= 0, 'includes', text, needle);
            check(text.startsWith(needle), at(text, needle, 0), 'starts', text, needle);
            check(text.startsWith(needle, from), at(text, needle, Math.min(from, text.length)), 'starts at', text, needle, from);
            check(text.endsWith(needle), at(text, needle, text.length - needle.length), 'ends', text, needle);
        }
    "#);
}

#[test]
fn split_and_replace_agree_with_plain_ones() {
    run(r#"
        function pieces(text, needle) {
            if (!needle) return Array.from({ length: text.length }, (_, i) => text.charAt(i));
            const out = [];
            let start = 0, found;
            while ((found = first(text, needle, start)) >= 0) { out.push(text.slice(start, found)); start = found + needle.length; }
            out.push(text.slice(start));
            return out;
        }
        const sets = ['ab', 'ab\u0101', 'abc,'];
        for (let round = 0; round < 1500; round++) {
            const text = letters(random(60), sets[random(sets.length)]);
            const needle = letters(1 + random(2), sets[random(sets.length)]);
            const all = pieces(text, needle);
            check(text.split(needle), all, 'split', text, needle);
            check(text.split(needle, 2), all.slice(0, 2), 'limit', text, needle);
            check(text.split(''), pieces(text, ''), 'units', text);
            for (const by of ['', '-', '\u0141long enough to be a rope of its own, surely']) {
                check(text.replaceAll(needle, by), all.join(by), 'replaceAll', text, needle, by);
                check(text.replaceAll(needle, () => by), all.join(by), 'by function', text, needle, by);
                const one = all.length > 1 ? all[0] + by + all.slice(1).join(needle) : text;
                check(text.replace(needle, by), one, 'replace', text, needle, by);
            }
        }
        check('abcabc'.replace('b', "[$&$`$'$$$1$<x>]"), "a[bacabc$$1$<x>]cabc", 'template');
        check('abcabc'.replaceAll('b', "[$`|$']"), "a[a|cabc]ca[abca|c]c", 'templates');
        check('abc'.replaceAll('', '-'), '-a-b-c-', 'empty');
    "#);
}

/// A string that becomes a property key stays the string it was.
#[test]
fn strings_keep_their_value_as_keys() {
    run(r#"
        for (const length of [0, 1, 7, 21, 22, 23, 40, 5000]) {
            for (const letter of ['k', '\xe9', '\u0101']) {
                const object = {};
                let joined = '';
                for (let i = 0; i < length; i++) joined += letter;
                const twin = letter.repeat(length);
                object[joined] = length;
                check(object[twin], length, 'read', length);
                check(twin in object, true, 'in', length);
                check(joined === twin && !(joined < twin) && joined <= twin, true, 'order', length);
                check(joined.length, length, 'length');
                check(Object.keys(object)[0] === twin, true, 'key', length);
                check((joined + 'x').length, length + 1, 'joined again');
                check(joined + 'x' > joined, true, 'longer');
                delete object[twin];
                check(joined in object, false, 'deleted', length);
            }
        }
    "#);
}
