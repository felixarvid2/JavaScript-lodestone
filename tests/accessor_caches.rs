//! What a site remembers of a getter, a setter or a key that is nowhere on the
//! prototype chain follows every edit of the chain.

use quickjs_oxide::engine::api::core::{Runtime, Value};

/// `read`, `write` and `miss` are one site each, warm on `node`; `own` on an
/// object with a getter of its own.
const SETUP: &str = "
    class Base {
        get name() { return 'base' + this.id }
        set name(v) { this.id = v }
    }
    class Middle extends Base {}
    class Node extends Middle { constructor(id) { super(); this.id = id } }
    const node = new Node(1), other = new Node(2);
    const exported = {};
    Object.defineProperty(exported, 'x', { get: () => 'live', configurable: true });
    const read = o => o.name, write = (o, v) => { o.name = v }, miss = o => o.nothing, own = o => o.x;
    const seen = [];
    let look = () => seen.push([read(node), read(other), String(miss(node)), String(own(exported))].join());
    for (let i = 0; i < 5; i++) { read(node); miss(node); own(exported); write(node, 1) }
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

const BEFORE: &str = "base1,base2,undefined,live";

#[track_caller]
fn becomes(edit: &str, after: &str) {
    check(edit, &format!("{BEFORE} {after} {after}"));
}

#[test]
fn a_getter_is_followed() {
    becomes("0", BEFORE);
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { get() { return 'new' } })",
        "new,new,undefined,live",
    );
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { value: 'data' })",
        "data,data,undefined,live",
    );
    becomes("delete Base.prototype.name", ",,undefined,live");
    becomes(
        "Object.defineProperty(Middle.prototype, 'name', { get() { return 'near' } })",
        "near,near,undefined,live",
    );
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { get: undefined })",
        ",,undefined,live",
    );
}

#[test]
fn an_object_of_its_own_shape_is_followed() {
    becomes(
        "Object.defineProperty(node, 'name', { value: 'own' })",
        "own,base2,undefined,live",
    );
    becomes(
        "Object.setPrototypeOf(node, { nothing: 'some' })",
        ",base2,some,live",
    );
    becomes(
        "Object.setPrototypeOf(Middle.prototype, { get name() { return 'moved' } })",
        "moved,moved,undefined,live",
    );
}

#[test]
fn an_absent_key_is_followed() {
    becomes("node.nothing = 'here'", "base1,base2,here,live");
    becomes("Base.prototype.nothing = 'there'", "base1,base2,there,live");
    becomes("Object.prototype.nothing = 'top'", "base1,base2,top,live");
    becomes(
        "Object.defineProperty(Object.prototype, 'nothing', { get() { return this.id } })",
        "base1,base2,1,live",
    );
}

#[test]
fn an_own_getter_is_followed() {
    becomes(
        "Object.defineProperty(exported, 'x', { get: () => 'next' })",
        "base1,base2,undefined,next",
    );
    becomes(
        "Object.defineProperty(exported, 'x', { value: 'data' })",
        "base1,base2,undefined,data",
    );
    becomes("delete exported.x", "base1,base2,undefined,undefined");
}

#[test]
fn a_setter_is_followed() {
    becomes("write(node, 7)", "base7,base2,undefined,live");
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { set(v) { this.id = 'set' + v } }); write(node, 7)",
        "baseset7,base2,undefined,live",
    );
    // Without a setter the write does nothing, and throws in strict code.
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { set: undefined }); write(node, 7)",
        BEFORE,
    );
    becomes(
        "Object.defineProperty(Base.prototype, 'name', { set: undefined });
         const strict = (() => { 'use strict'; return (o, v) => { o.name = v } })();
         for (let i = 0; i < 3; i++) try { strict(node, 7) } catch (e) { node.id = e.name }",
        "baseTypeError,base2,undefined,live",
    );
    becomes(
        "Object.defineProperty(Middle.prototype, 'name', { value: 0, writable: true }); write(node, 7)",
        "7,0,undefined,live",
    );
}

#[test]
fn a_getter_that_edits_the_chain_runs_once() {
    check(
        "Object.defineProperty(Base.prototype, 'name', { get() {
            delete Base.prototype.name; Base.prototype.name = 'later'; return 'first' } })",
        &format!("{BEFORE} first,later,undefined,live later,later,undefined,live"),
    );
}

/// The same for a computed key.
#[test]
fn a_computed_key_is_followed() {
    const LOOK: &str = "
        const at = (o, k) => o[k];
        const three = () => [at(node, 'name'), String(at(node, 'nothing')), String(at(node, sym))].join();
        const sym = Symbol(), before = [three(), three(), three()].join(' ');
    ";
    for (edit, after) in [
        ("0", "base1,undefined,undefined"),
        ("Base.prototype.nothing = 1", "base1,1,undefined"),
        ("Object.prototype[sym] = 2", "base1,undefined,2"),
        ("node.nothing = 3", "base1,3,undefined"),
        (
            "Object.defineProperty(Middle.prototype, 'name', { get() { return 'near' } })",
            "near,undefined,undefined",
        ),
        ("delete Base.prototype.name", ",undefined,undefined"),
    ] {
        check(
            &format!("{LOOK} {edit}; seen.length = 0; look = () => seen.push(three())"),
            &format!("{after} {after}"),
        );
    }
}

#[test]
fn many_shapes_and_collections_keep_the_answers() {
    let runtime = Runtime::new();
    let context = runtime.new_context().unwrap();
    let source = format!(
        "{{ {SETUP}
        let wrong = 0;
        for (let round = 0; round < 40; round++) {{
            const objects = [];
            for (let i = 0; i < 40; i++) {{
                const o = new Node(i);
                o['k' + (i * 7 + round) % 60] = 1;
                objects.push(o);
            }}
            for (let again = 0; again < 3; again++) for (let i = 0; i < 40; i++) {{
                const o = objects[i];
                if (read(o) !== 'base' + i || miss(o) !== undefined) wrong++;
                write(o, i);
                const key = 'k' + (i * 7 + round) % 60;
                if (new Function('o', 'return o.' + key)(o) !== 1) wrong++;
            }}
        }}
        String(wrong) }}"
    );
    match context.eval(&source) {
        Ok(Value::String(text)) => assert_eq!(text.to_utf8_lossy(), "0"),
        other => panic!("{other:?}"),
    }
}
