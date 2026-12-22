//! Host data the collector follows: cycles through Rust values are freed, and
//! nothing a live owner names is.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use quickjs_oxide::engine::api::core::{
    Context, JsString, ObjectRef, PropertyKey, Runtime, Trace, Traced, Tracer, Value, WeakTraced,
};

/// An event target: its listeners usually hold it.
struct Target {
    listeners: RefCell<Vec<ObjectRef>>,
    dropped: Rc<Cell<u32>>,
}

impl Trace for Target {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        tracer.visit(&self.listeners);
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.dropped.set(self.dropped.get() + 1);
    }
}

fn target(context: &Context, dropped: &Rc<Cell<u32>>) -> ObjectRef {
    let target = Target {
        listeners: RefCell::default(),
        dropped: Rc::clone(dropped),
    };
    context.new_traced_object(target, None).unwrap()
}

fn object(value: Value) -> ObjectRef {
    match value {
        Value::Object(object) => object,
        other => panic!("not an object: {other:?}"),
    }
}

fn key(name: &str) -> PropertyKey {
    PropertyKey::from_js_string(JsString::try_from_utf8(name).unwrap())
}

fn call(context: &Context, function: &ObjectRef, args: &[Value]) -> Value {
    let function = context.as_callable(function).unwrap().unwrap();
    context.call(&function, Value::Undefined, args).unwrap()
}

/// A closure over `target`.
fn listener(context: &Context, target: &ObjectRef) -> ObjectRef {
    let make = object(context.eval("target => () => target").unwrap());
    object(call(context, &make, &[Value::Object(target.clone())]))
}

fn listen(context: &Context, target: &ObjectRef, listener: ObjectRef) {
    let data = context.traced_data::<Target>(target).unwrap().unwrap();
    data.listeners.borrow_mut().push(listener);
}

#[test]
fn a_cycle_through_a_listener_is_collected() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let dropped = Rc::new(Cell::new(0));
    for _ in 0..10 {
        let target = target(&context, &dropped);
        listen(&context, &target, listener(&context, &target));
    }
    // One that JavaScript still reaches, and one that Rust does.
    let reached = target(&context, &dropped);
    listen(&context, &reached, listener(&context, &reached));
    context
        .set_property(
            &context.global_object().unwrap(),
            &key("reached"),
            Value::Object(reached.clone()),
        )
        .unwrap();
    drop(reached);
    let held = target(&context, &dropped);
    listen(&context, &held, listener(&context, &held));
    for _ in 0..2 {
        runtime.run_gc().unwrap();
        assert_eq!(dropped.get(), 10);
    }
    let data = context.traced_data::<Target>(&held).unwrap().unwrap();
    let listener = data.listeners.borrow()[0].clone();
    assert_eq!(call(&context, &listener, &[]), Value::Object(held.clone()));
    drop((data, listener, held));
    runtime.run_gc().unwrap();
    assert_eq!(dropped.get(), 11);
    context.eval("reached = null").unwrap();
    runtime.run_gc().unwrap();
    assert_eq!(dropped.get(), 12);
}

#[test]
fn a_reference_owned_elsewhere_too_is_a_root() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let dropped = Rc::new(Cell::new(0));
    let target = target(&context, &dropped);
    let listener = object(context.eval("({ kept: 7 })").unwrap());
    listen(&context, &target, listener.clone());
    drop(target);
    runtime.run_gc().unwrap();
    assert_eq!(dropped.get(), 1);
    // The clone outlives the datum that held the other.
    assert_eq!(
        context.get_property(&listener, &key("kept")).unwrap(),
        Value::Int(7)
    );
}

#[test]
fn the_datum_held_by_rust_keeps_its_object() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let dropped = Rc::new(Cell::new(0));
    let target = target(&context, &dropped);
    listen(&context, &target, listener(&context, &target));
    let data = context.traced_data::<Target>(&target).unwrap().unwrap();
    drop(target);
    runtime.run_gc().unwrap();
    assert_eq!(dropped.get(), 0);
    let listener = data.listeners.borrow()[0].clone();
    let target = object(call(&context, &listener, &[]));
    assert!(
        context
            .traced_data::<Target>(&target)
            .unwrap()
            .unwrap()
            .ptr_eq(&data)
    );
}

#[test]
fn a_cell_borrowed_during_a_collection_keeps_its_values() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let dropped = Rc::new(Cell::new(0));
    let target = target(&context, &dropped);
    listen(
        &context,
        &target,
        object(context.eval("({ kept: 7 })").unwrap()),
    );
    let data = context.traced_data::<Target>(&target).unwrap().unwrap();
    let listeners = data.listeners.borrow_mut();
    runtime.run_gc().unwrap();
    assert_eq!(
        context.get_property(&listeners[0], &key("kept")).unwrap(),
        Value::Int(7)
    );
}

struct Node {
    name: &'static str,
    next: RefCell<Option<Traced<Node>>>,
    value: RefCell<Value>,
}

impl Trace for Node {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        tracer.visit(&self.next);
        tracer.visit(&self.value);
    }
}

fn node(context: &Context, name: &'static str) -> Traced<Node> {
    context
        .new_traced(Node {
            name,
            next: RefCell::default(),
            value: RefCell::new(Value::Undefined),
        })
        .unwrap()
}

#[test]
fn shared_rust_values_are_collected_with_their_cycles() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let (first, second) = (node(&context, "first"), node(&context, "second"));
    *first.next.borrow_mut() = Some(second.clone());
    *second.next.borrow_mut() = Some(first.clone());
    *second.value.borrow_mut() = context.eval("({ v: 5 })").unwrap();
    let weak: [WeakTraced<Node>; 2] = [first.downgrade(), second.downgrade()];
    drop(second);
    runtime.run_gc().unwrap();
    let second = weak[1].upgrade().expect("reached from `first`");
    assert_eq!(second.name, "second");
    let value = object(second.value.borrow().clone());
    assert_eq!(
        context.get_property(&value, &key("v")).unwrap(),
        Value::Int(5)
    );
    drop((first, second, value));
    runtime.run_gc().unwrap();
    assert!(weak.iter().all(|node| node.upgrade().is_none()));
}

#[test]
fn a_value_of_another_runtime_stays_a_root_there() {
    let (runtime, other) = (Runtime::new(), Runtime::new());
    let context = runtime.context();
    let foreign = object(other.context().eval("({ kept: 7 })").unwrap());
    let holder = node(&context, "holder");
    *holder.value.borrow_mut() = Value::Object(foreign);
    runtime.run_gc().unwrap();
    other.run_gc().unwrap();
    let foreign = object(holder.value.borrow().clone());
    assert_eq!(
        other
            .context()
            .get_property(&foreign, &key("kept"))
            .unwrap(),
        Value::Int(7)
    );
}

#[test]
fn data_dropped_while_a_script_runs_leaves_no_stale_handle() {
    let runtime = Runtime::new();
    let context = runtime.context();
    let dropped = Rc::new(Cell::new(0));
    let count = Rc::clone(&dropped);
    context
        .define_function(
            &context.global_object().unwrap(),
            "makeTarget",
            1,
            move |scope: &mut quickjs_oxide::engine::api::core::Scope<'_>| {
                let Value::Object(listener) = scope.arg(0) else {
                    return Ok(Value::Undefined);
                };
                let target = Target {
                    listeners: RefCell::new(vec![listener]),
                    dropped: Rc::clone(&count),
                };
                Ok(Value::Object(scope.new_traced_object(target, None)?))
            },
        )
        .unwrap();
    // Collections run inside the script; the handles of the data they drop
    // are released only after it.
    let rounds = if cfg!(feature = "gc-stress") {
        100
    } else {
        20_000
    };
    context
        .eval(&format!(
            "for (let i = 0; i < {rounds}; i++) {{
                 const listener = {{ i, junk: [i, i, i, i, i, i, i, i] }};
                 listener.target = makeTarget(listener);
             }}",
        ))
        .unwrap();
    assert!(dropped.get() > 0, "a collection ran in the script");
    runtime.run_gc().unwrap();
    assert_eq!(dropped.get(), rounds);
}
