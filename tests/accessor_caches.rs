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

/// A getter's frame is one of the running loop: whatever kind of function it is, however it ends
/// and however deep it is.
#[test]
fn a_getter_runs_as_any_function() {
    let own = "(get) => Object.defineProperty({ v: 1 }, 'x', { get, configurable: true })";
    let twice = |setup: &str, expected: &str| {
        let runtime = Runtime::new();
        let context = runtime.new_context().unwrap();
        let source = format!(
            "{{ const own = {own}, read = (o) => o.x;
               const text = (o) => {{ try {{ return String(read(o)) }} catch (e) {{ return e.name }} }};
               {setup}; [text(o), text(o), text(o)].join(' ') }}"
        );
        match context.eval(&source) {
            Ok(Value::String(text)) => {
                assert_eq!(text.to_utf8_lossy(), [expected; 3].join(" "), "{setup}");
            }
            other => panic!("{setup}: {other:?}"),
        }
    };
    for (get, expected) in [
        ("function () { return this.v + 1 }", "2"),
        (
            "function () { return arguments.length + typeof this }",
            "0object",
        ),
        (
            "function (a, b = 4) { let s = b; for (const q of [1, 2]) s += q; return s + typeof a }",
            "7undefined",
        ),
        ("function () { throw new RangeError }", "RangeError"),
        (
            "function () { try { return this.none.x } catch (e) { return e.name } }",
            "TypeError",
        ),
        ("function () { return this.x }", "InternalError"),
        ("function* () { yield 1 }", "[object Generator]"),
        ("async function () { }", "[object Promise]"),
        ("class { }", "TypeError"),
        ("function () { return this.v }.bind({ v: 5 })", "5"),
        ("new Proxy(function () { return 9 }, {})", "9"),
        (
            "Object.getOwnPropertyDescriptor(Map.prototype, 'size').get.bind(new Map([[1, 2]]))",
            "1",
        ),
        (
            "Object.getOwnPropertyDescriptor(Map.prototype, 'size').get",
            "TypeError",
        ),
        (
            "function () { return [1, 2].map((v) => own(() => v + 1).x).join('') }",
            "23",
        ),
    ] {
        twice(&format!("const o = own({get})"), expected);
    }
    twice(
        "class A { get x() { return 1 + this.v } } class B extends A { v = 2; get x() { return super.x + 10 } } const o = new B",
        "13",
    );
    twice(
        "Object.defineProperty(Number.prototype, 'x', { get() { 'use strict'; return typeof this } }); const o = 5",
        "number",
    );
    twice(
        "Object.defineProperty(Number.prototype, 'x', { get() { return typeof this } }); const o = 5",
        "object",
    );
}

/// The getter's frame says where it was read.
#[test]
fn a_getter_in_a_backtrace() {
    let runtime = Runtime::new();
    let context = runtime.new_context().unwrap();
    let source = "const o = { get x() {\n return new Error('here').stack } };
        const read = (o) => o.v +\n o.x;\n
        read(o); read(o).replace(/[(][^:]*:/g, '(')";
    match context.eval(source) {
        Ok(Value::String(text)) => {
            let text = text.to_utf8_lossy();
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|line| line.starts_with("at "))
                .collect();
            assert!(lines[0].contains("at get x (2:"), "{text}");
            assert!(lines[1].contains("at read (4:"), "{text}");
        }
        other => panic!("{other:?}"),
    }
}

/// Names on a typed array are cached as on any object; keys that write a number are its own.
#[test]
fn a_typed_array_is_ordinary_but_for_numbers() {
    let runtime = Runtime::new();
    let context = runtime.new_context().unwrap();
    let source = "{
        const plain = Object.create(Uint8Array.prototype), out = [];
        Uint8Array.prototype['1.5'] = 7; Uint8Array.prototype.foo = 8;
        const number = (o) => o['1.5'], foo = (o) => o.foo, length = (o) => o.length;
        for (let i = 0; i < 3; i++) {
            const typed = new Uint8Array(i + 1);
            out.push(number(plain), String(number(typed)), foo(typed), foo(plain), length(typed));
        }
        const typed = new Uint8Array(3);
        out.push(length(typed));
        Object.defineProperty(typed, 'length', { value: 9 });
        out.push(length(typed), length(new Uint8Array(4)));
        const room = new Uint8Array(new ArrayBuffer(8, { maxByteLength: 16 }));
        out.push(length(room)); room.buffer.resize(12); out.push(length(room));
        out.join() }";
    match context.eval(source) {
        Ok(Value::String(text)) => assert_eq!(
            text.to_utf8_lossy(),
            "7,undefined,8,8,1,7,undefined,8,8,2,7,undefined,8,8,3,3,9,4,8,12"
        ),
        other => panic!("{other:?}"),
    }
}
