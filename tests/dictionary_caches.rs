//! An object past the transition tree's size keeps its properties in a
//! dictionary; what inline caches hold of one follows every edit.

use quickjs_oxide::engine::api::core::{Runtime, Value};

/// `big` has 100 properties `p0` to `p99`; `get`, `call` and `set` are one
/// site each, warm on it.
const SETUP: &str = "
    class Base { method() { return 'base' } get late() { return 'getter' } }
    class Big extends Base { constructor() { super(); for (let i = 0; i < 100; i++) this['p' + i] = i } }
    const big = new Big, other = new Big;
    const get = o => o.p7, call = o => o.method(), set = (o, v) => { o.p7 = v };
    const seen = [];
    const look = () => seen.push([get(big), call(big), get(other)].join());
    for (let i = 0; i < 5; i++) { get(big); call(big); set(big, 7) }
";

#[track_caller]
fn check(edit: &str, expected: &str) {
    let runtime = Runtime::new();
    let context = runtime.new_context().unwrap();
    let source = format!("{{ {SETUP} look(); {edit}; look(); look(); seen.join(' ') }}");
    match context.eval(&source) {
        Ok(Value::String(text)) => assert_eq!(text.to_utf8_lossy(), expected, "{edit}"),
        other => panic!("{edit}: {other:?}"),
    }
}

#[test]
fn an_own_property_is_followed() {
    check("set(big, 'w')", "7,base,7 w,base,7 w,base,7");
    check("delete big.p7", "7,base,7 ,base,7 ,base,7");
    check(
        "delete big.p7; big.p100 = 'slot'",
        "7,base,7 ,base,7 ,base,7",
    );
    check(
        "delete big.p7; big.x = 1; big.p7 = 'new'",
        "7,base,7 new,base,7 new,base,7",
    );
    check(
        "Object.defineProperty(big, 'p7', { get() { return 'got' } })",
        "7,base,7 got,base,7 got,base,7",
    );
    check(
        "Big.prototype.p7 = 'proto'; delete big.p7",
        "7,base,7 proto,base,7 proto,base,7",
    );
}

#[test]
fn a_write_sees_new_attributes() {
    check(
        "Object.defineProperty(big, 'p7', { writable: false }); set(big, 'no')",
        "7,base,7 7,base,7 7,base,7",
    );
    check(
        "Object.freeze(big); set(big, 'no')",
        "7,base,7 7,base,7 7,base,7",
    );
    check(
        "Object.defineProperty(big, 'p7', { set(v) { this.p8 = v } }); set(big, 'to8'); set(other, big.p8)",
        "7,base,7 ,base,to8 ,base,to8",
    );
}

#[test]
fn an_inherited_property_is_followed() {
    check("big.method = () => 'own'", "7,base,7 7,own,7 7,own,7");
    check(
        "Base.prototype.method = () => 'changed'",
        "7,base,7 7,changed,7 7,changed,7",
    );
    check(
        "Big.prototype.method = () => 'nearer'",
        "7,base,7 7,nearer,7 7,nearer,7",
    );
    check(
        "Object.setPrototypeOf(big, { method: () => 'moved' })",
        "7,base,7 7,moved,7 7,moved,7",
    );
}

#[test]
fn an_object_edited_without_end_stays_right() {
    check(
        "let wrong = 0; for (let i = 0; i < 1000; i++) { delete big.p7; if (get(big) !== undefined) wrong++; \
         big['q' + i] = i; big.p7 = i; if (get(big) !== i || call(big) !== 'base') wrong++ } seen.push(wrong)",
        "7,base,7 0 999,base,7 999,base,7",
    );
}
