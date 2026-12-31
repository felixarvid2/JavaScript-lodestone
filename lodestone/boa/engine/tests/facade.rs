//! The facade as an embedder uses it.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_engine::builtins::promise::PromiseState;
use boa_engine::class::{Class, ClassBuilder};
use boa_engine::context::{ContextBuilder, HostHooks};
use boa_engine::job::JobCallback;
use boa_engine::module::{Module, ModuleLoaded, ModuleLoader, ModuleRequest, Referrer};
use boa_engine::object::builtins::{JsArrayBuffer, JsPromise};
use boa_engine::object::{ConstructorBuilder, JsObject, ObjectInitializer};
use boa_engine::property::{Attribute, PropertyDescriptor, PropertyKey};
use boa_engine::{
    Context, JsData, JsNativeError, JsNativeErrorKind, JsResult, JsString, JsValue, NativeFunction,
    Source, js_string,
};
use boa_gc::{Finalize, Gc, Trace, Tracer, WeakGc};

fn eval(context: &mut Context<'_>, source: &str) -> JsValue {
    context
        .eval(Source::from_bytes(source))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn text(context: &mut Context<'_>, source: &str) -> String {
    eval(context, source)
        .to_string(context)
        .unwrap()
        .to_std_string_escaped()
}

#[test]
fn promises_settle_when_the_jobs_run() {
    let mut context = Context::default();
    eval(
        &mut context,
        "var log = []; Promise.resolve(1).then(v => log.push(v)); log.push(0);",
    );
    assert_eq!(text(&mut context, "log.join()"), "0");
    context.run_jobs().unwrap();
    assert_eq!(text(&mut context, "log.join()"), "0,1");

    let (promise, functions) = JsPromise::new_pending(&mut context);
    let chained = promise
        .then(
            Some(
                NativeFunction::from_fn_ptr(
                    |_, args, _| Ok((args[0].as_i32().unwrap() + 1).into()),
                )
                .to_js_function(context.realm()),
            ),
            None,
            &mut context,
        )
        .unwrap();
    assert_eq!(promise.state(&mut context), PromiseState::Pending);
    functions
        .resolve
        .call(&JsValue::undefined(), &[41.into()], &mut context)
        .unwrap();
    context.collect_garbage();
    context.run_jobs().unwrap();
    assert_eq!(
        chained.state(&mut context),
        PromiseState::Fulfilled(42.into())
    );
}

#[derive(Default)]
struct Loader {
    asked: RefCell<Vec<String>>,
    /// Imports answered later, by the test.
    later: RefCell<Vec<(String, ModuleLoaded)>>,
}

impl ModuleLoader for Loader {
    fn load_imported_module(
        self: Rc<Self>,
        _: Referrer,
        request: ModuleRequest,
        loaded: ModuleLoaded,
        context: &mut Context<'_>,
    ) {
        let specifier = request.specifier().to_std_string_escaped();
        self.asked.borrow_mut().push(specifier.clone());
        if specifier == "later" {
            self.later.borrow_mut().push((specifier, loaded));
        } else if specifier == "value" {
            let module = Module::from_value_as_default(7.into(), context);
            loaded.finish(module, context);
        } else {
            let error = JsNativeError::typ().with_message("no such module");
            loaded.finish(Err(error.into()), context);
        }
    }
}

#[test]
fn modules_load_through_the_loader_now_or_later() {
    let loader = Rc::new(Loader::default());
    let mut context = ContextBuilder::new()
        .module_loader(Rc::clone(&loader))
        .build()
        .unwrap();
    let source = "import seven from 'value'; import two from 'later';
                  export const sum = seven + two;";
    let module = Module::parse(Source::from_bytes(source), None, &mut context).unwrap();
    let promise = module.load_link_evaluate(&mut context);
    context.run_jobs().unwrap();
    assert_eq!(promise.state(&mut context), PromiseState::Pending);
    assert_eq!(*loader.asked.borrow(), ["value", "later"]);

    let (_, loaded) = loader.later.borrow_mut().pop().unwrap();
    context.collect_garbage();
    let two = Module::parse(Source::from_bytes("export default 2;"), None, &mut context);
    loaded.finish(two, &mut context);
    context.run_jobs().unwrap();
    assert_eq!(
        promise.state(&mut context),
        PromiseState::Fulfilled(JsValue::undefined())
    );
    let namespace = module.namespace(&mut context).unwrap();
    let sum = namespace.get(js_string!("sum"), &mut context).unwrap();
    assert_eq!(sum.as_i32(), Some(9));

    // `import()` of a module the loader refuses rejects.
    eval(
        &mut context,
        "var seen; import('missing').catch(e => seen = e.constructor.name + ' ' + e.message);
         import('value').then(m => seen += ' ' + m.default);",
    );
    context.run_jobs().unwrap();
    assert_eq!(text(&mut context, "seen"), "TypeError no such module 7");
}

#[derive(Trace, Finalize, JsData)]
struct Holder {
    held: JsObject,
    #[unsafe_ignore_trace]
    dropped: Rc<Cell<bool>>,
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

#[test]
fn traced_host_data_lives_as_long_as_its_object() {
    let mut context = Context::default();
    let dropped = Rc::new(Cell::new(false));
    let held = eval(&mut context, "({answer: 42})").as_object().unwrap();
    let prototype = eval(&mut context, "Object.prototype").as_object().unwrap();
    let host = JsObject::from_proto_and_data(
        prototype,
        Holder {
            held,
            dropped: Rc::clone(&dropped),
        },
    );
    context
        .register_global_property(js_string!("host"), host.clone(), Attribute::all())
        .unwrap();
    // Only the global names it now.
    drop(host);
    context.collect_garbage();
    assert!(!dropped.get());
    let host = eval(&mut context, "host").as_object().unwrap();
    let holder = host.downcast_ref::<Holder>().unwrap();
    let held = holder.held.clone();
    drop(holder);
    let answer = held.get(js_string!("answer"), &mut context).unwrap();
    assert_eq!(answer.as_i32(), Some(42));
    drop((host, held));
    eval(&mut context, "host = null");
    context.collect_garbage();
    context.collect_garbage();
    assert!(dropped.get());
}

/// A tree with objects that stand for its nodes, made on demand: it leads to
/// those that script changed, and owns none.
#[derive(Default)]
struct Tree(RefCell<Vec<WeakGc<Leaf>>>);

#[derive(Trace, Finalize)]
struct Leaf(RefCell<Option<JsObject>>);

#[derive(Trace, Finalize, JsData)]
struct LeafData(Gc<Leaf>);

impl Finalize for Tree {}
impl JsData for Tree {}
impl Trace for Tree {
    fn trace(&self, tracer: &mut Tracer<'_, '_>) {
        if tracer.marking().is_none() {
            return;
        }
        for leaf in self.0.borrow().iter().filter_map(WeakGc::upgrade) {
            if let Some(object) = &*leaf.0.borrow()
                && object.is_changed(tracer)
            {
                object.reach(tracer);
            }
        }
    }

    fn run_finalizer(&self) {}
}

#[test]
fn a_tree_keeps_the_objects_script_has_changed() {
    let mut context = Context::default();
    let tree = Tree::default();
    for name in [
        "plain", "written", "key", "bent", "sealed", "hidden", "read",
    ] {
        let leaf = Gc::new(Leaf(RefCell::new(None)));
        let object = JsObject::from_proto_and_data(None, LeafData(leaf.clone()));
        *leaf.0.borrow_mut() = Some(object.clone());
        tree.0.borrow_mut().push(WeakGc::new(&leaf));
        context
            .register_global_property(JsString::from(name), object, Attribute::all())
            .unwrap();
    }
    let tree = JsObject::from_proto_and_data(None, tree);
    context
        .register_global_property(js_string!("tree"), tree.clone(), Attribute::all())
        .unwrap();
    eval(
        &mut context,
        "const map = new WeakMap;
         written.x = {}; map.set(key, 1); Object.setPrototypeOf(bent, {}); map.has(read);
         Object.preventExtensions(sealed);
         class Bare { constructor(o) { return o } }
         class Hidden extends Bare { #x = 1 }
         new Hidden(hidden); read.x;
         plain = written = key = bent = sealed = hidden = read = null",
    );
    let alive = |tree: &JsObject| -> Vec<bool> {
        let tree = tree.downcast_ref::<Tree>().unwrap();
        let leaves = tree.0.borrow();
        leaves.iter().map(WeakGc::is_upgradable).collect()
    };
    context.collect_garbage();
    context.collect_garbage();
    let kept = [false, true, true, true, true, true, false];
    assert_eq!(alive(&tree), kept);
    // They go with the tree.
    let leaves = tree.downcast_ref::<Tree>().unwrap().0.borrow().clone();
    drop(tree);
    eval(&mut context, "tree = null");
    context.collect_garbage();
    context.collect_garbage();
    assert!(leaves.iter().all(|leaf| !leaf.is_upgradable()));
}

#[test]
fn native_classes_construct_and_keep_their_captures() {
    let mut context = Context::default();
    let base = eval(&mut context, "({tag: 'kept'})").as_object().unwrap();
    let constructor = NativeFunction::from_copy_closure_with_captures(
        |new_target, args, base: &JsObject, context| {
            if new_target.is_undefined() {
                return Err(JsNativeError::typ().with_message("use new").into());
            }
            let prototype = new_target
                .as_object()
                .unwrap()
                .get(js_string!("prototype"), context)?
                .as_object()
                .unwrap();
            let object = JsObject::from_proto_and_data(prototype, ());
            let tag = base.get(js_string!("tag"), context)?;
            object.set(js_string!("tag"), tag, true, context)?;
            let value = args.first().cloned().unwrap_or_default();
            object.set(js_string!("value"), value, true, context)?;
            Ok(object.into())
        },
        base,
    );
    let class = ConstructorBuilder::new(&mut context, constructor)
        .name("Point")
        .length(1)
        .method(
            NativeFunction::from_fn_ptr(|this, _, context| {
                this.as_object()
                    .ok_or_else(|| JsNativeError::typ().with_message("no this"))?
                    .get(js_string!("value"), context)
            }),
            js_string!("read"),
            0,
        )
        .static_property(js_string!("origin"), 0, Attribute::ENUMERABLE)
        .build();
    context
        .register_global_property(js_string!("Point"), class.constructor(), Attribute::all())
        .unwrap();
    context.collect_garbage();
    assert_eq!(
        text(
            &mut context,
            "class Sub extends Point {}; const p = new Sub(5);
             [p.read(), p.tag, p instanceof Point, p instanceof Sub,
              Point.name, Point.length, Point.origin].join()"
        ),
        "5,kept,true,true,Point,1,0"
    );
    assert_eq!(
        text(&mut context, "try { Point() } catch (e) { e.message }"),
        "use new"
    );
}

#[test]
fn property_descriptors_are_defined_and_read_back() {
    let mut context = Context::default();
    let object = ObjectInitializer::new(&mut context)
        .property(js_string!("fixed"), 1, Attribute::ENUMERABLE)
        .function(
            NativeFunction::from_fn_ptr(|_, _, _| Ok(2.into())),
            js_string!("two"),
            0,
        )
        .build();
    let getter =
        NativeFunction::from_fn_ptr(|_, _, _| Ok(3.into())).to_js_function(context.realm());
    object
        .define_property_or_throw(
            js_string!("three"),
            PropertyDescriptor::builder().get(getter).configurable(true),
            &mut context,
        )
        .unwrap();
    let fixed = object
        .get_own_property(js_string!("fixed"), &mut context)
        .unwrap()
        .unwrap();
    assert_eq!(fixed.value(), Some(&1.into()));
    assert_eq!(
        (fixed.writable(), fixed.enumerable(), fixed.configurable()),
        (Some(false), Some(true), Some(false))
    );
    let three = object
        .get_own_property(js_string!("three"), &mut context)
        .unwrap()
        .unwrap();
    assert!(three.is_accessor_descriptor());
    assert_eq!(three.enumerable(), Some(false));
    // A redefinition the property refuses throws a TypeError.
    let error = object
        .define_property_or_throw(
            js_string!("fixed"),
            PropertyDescriptor::builder().value(2),
            &mut context,
        )
        .unwrap_err();
    assert_eq!(kind(&mut context, &error), JsNativeErrorKind::Type);
    context
        .register_global_property(js_string!("o"), object, Attribute::all())
        .unwrap();
    assert_eq!(
        text(
            &mut context,
            "[Object.keys(o), o.two(), o.two.name, o.three].join()"
        ),
        "fixed,2,two,3"
    );
}

fn kind(context: &mut Context<'_>, error: &boa_engine::JsError) -> JsNativeErrorKind {
    error.try_native(context).unwrap().kind().clone()
}

#[test]
fn errors_cross_the_boundary_both_ways() {
    let mut context = Context::default();
    context
        .register_global_builtin_callable(
            js_string!("fail"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| {
                Err(JsNativeError::range()
                    .with_message("too far")
                    .with_cause(JsNativeError::typ().with_message("why"))
                    .into())
            }),
        )
        .unwrap();
    context
        .register_global_builtin_callable(
            js_string!("call"),
            1,
            NativeFunction::from_fn_ptr(|_, args, context| {
                args[0]
                    .as_callable()
                    .unwrap()
                    .call(&JsValue::undefined(), &[], context)
            }),
        )
        .unwrap();
    assert_eq!(
        text(
            &mut context,
            "try { fail() } catch (e) { [e instanceof RangeError, e.message, e.cause.message].join() }"
        ),
        "true,too far,why"
    );
    // A value thrown in script passes through a host function unchanged.
    assert_eq!(
        text(
            &mut context,
            "const thrown = {}; try { call(() => { throw thrown }) } catch (e) { String(e === thrown) }"
        ),
        "true"
    );
    let error = context.eval(Source::from_bytes("null.x")).unwrap_err();
    assert_eq!(kind(&mut context, &error), JsNativeErrorKind::Type);
    assert!(error.to_string().starts_with("TypeError: "), "{error}");
    let error = context.eval(Source::from_bytes("(")).unwrap_err();
    assert_eq!(kind(&mut context, &error), JsNativeErrorKind::Syntax);
    let error = context.eval(Source::from_bytes("throw 5")).unwrap_err();
    assert!(error.is_catchable());
    assert_eq!(error.as_opaque(), Some(&5.into()));
}

#[test]
fn a_stack_overflow_is_a_range_error() {
    let mut context = Context::default();
    for source in [
        "function f() { f() } f()",
        "const o = { get x() { return this.x } }; o.x",
        "const t = { toString() { return `${this}` } }; `${t}`",
        "function g() { [1].forEach(g) } g()",
        "function h() { new Function('h()'); eval('h()') } h()",
        "let a = []; for (let i = 0; i < 1e6; i++) a = [a]; String(a)",
        "const o = { toJSON() { return { o } } }; JSON.stringify(o)",
        "const p = new Proxy(function () {}, { apply() { return p() } }); p()",
        "JSON.parse('['.repeat(1e6))",
    ] {
        let caught = format!("try {{ {source}; 'no error' }} catch (e) {{ e.constructor.name }}");
        assert_eq!(text(&mut context, &caught), "RangeError", "{source}");
    }
    assert_eq!(eval(&mut context, "1 + 1").as_i32(), Some(2));
}

#[test]
fn modules_run_in_jobs_where_a_deadline_stops_them() {
    let mut context = ContextBuilder::new()
        .module_loader(Rc::new(Loader::default()))
        .build()
        .unwrap();
    let source = Source::from_bytes("globalThis.ran = true; for (;;) {}");
    let module = Module::parse(source, None, &mut context).unwrap();
    let promise = module.load_link_evaluate(&mut context);
    assert_eq!(text(&mut context, "typeof ran"), "undefined");
    context.set_deadline(Some(Instant::now() + Duration::from_millis(20)));
    assert!(!context.run_jobs().unwrap_err().is_catchable());
    context.set_deadline(None);
    assert_eq!(text(&mut context, "typeof ran"), "boolean");
    assert_eq!(promise.state(&mut context), PromiseState::Pending);
}

#[test]
fn a_deadline_stops_a_script_and_no_catch_sees_it() {
    let mut context = Context::default();
    context.set_deadline(Some(Instant::now() + Duration::from_millis(20)));
    let error = context
        .eval(Source::from_bytes(
            "var caught = 0; try { for (;;) {} } catch { caught = 1 } finally { caught = 2 }",
        ))
        .unwrap_err();
    assert!(!error.is_catchable(), "{error}");
    context.set_deadline(None);
    assert_eq!(eval(&mut context, "caught").as_i32(), Some(0));

    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(100_000);
    let error = context.eval(Source::from_bytes("for (;;) {}")).unwrap_err();
    assert!(!error.is_catchable(), "{error}");
    // The count starts again with each entry.
    eval(&mut context, "for (let i = 0; i < 1000; i++) {}");
}

fn check(result: JsResult<JsValue>) -> JsValue {
    result.unwrap()
}

#[test]
fn a_host_function_stopped_by_the_deadline_stops_its_caller() {
    let mut context = Context::default();
    check(
        context
            .register_global_builtin_callable(
                js_string!("call"),
                1,
                NativeFunction::from_fn_ptr(|_, args, context| {
                    let spin = args[0].as_callable().unwrap();
                    // Swallowing the stop must not let the script go on.
                    drop(spin.call(&JsValue::undefined(), &[], context));
                    Ok(JsValue::undefined())
                }),
            )
            .map(|()| JsValue::undefined()),
    );
    context.set_deadline(Some(Instant::now() + Duration::from_millis(20)));
    let error = context
        .eval(Source::from_bytes(
            "call(() => { for (;;) {} }); for (;;) {}",
        ))
        .unwrap_err();
    assert!(!error.is_catchable(), "{error}");
}

#[test]
fn source_nested_too_deeply_is_a_syntax_error() {
    let mut context = Context::default();
    let caught = "try { eval('['.repeat(1e6)) } catch (e) { e.constructor.name }";
    assert_eq!(text(&mut context, caught), "SyntaxError");
}

/// The native recursion limit is only stored: the engine's own guard on the
/// native stack bounds calls from native code into script.
#[test]
fn the_native_recursion_limit_is_stored_and_not_enforced() {
    let mut context = Context::default();
    context.runtime_limits_mut().set_native_recursion_limit(2);
    assert_eq!(context.runtime_limits_mut().native_recursion_limit(), 2);
    let nested = "function f(n) { return n ? [n - 1].map(f)[0] : 'done' } f(20)";
    assert_eq!(text(&mut context, nested), "done");
}

#[test]
fn the_loop_count_starts_again_with_each_job_and_module() {
    let mut context = Context::default();
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(100_000);
    eval(
        &mut context,
        "var done = 0;
         for (let n = 0; n < 50; n++)
             Promise.resolve().then(() => { for (let i = 0; i < 10_000; i++); done++ });",
    );
    context.run_jobs().unwrap();
    assert_eq!(eval(&mut context, "done").as_i32(), Some(50));

    for _ in 0..50 {
        let source = Source::from_bytes("for (let i = 0; i < 10_000; i++);");
        let module = Module::parse(source, None, &mut context).unwrap();
        let promise = module.load_link_evaluate(&mut context);
        context.run_jobs().unwrap();
        assert_eq!(
            promise.state(&mut context),
            PromiseState::Fulfilled(JsValue::undefined())
        );
    }
}

#[derive(Trace, Finalize, JsData)]
struct Counter {
    count: i32,
}

impl Counter {
    fn read(this: &JsValue) -> JsResult<i32> {
        let object = this.as_object();
        let counter = object
            .as_ref()
            .and_then(|object| object.downcast_ref::<Counter>())
            .ok_or_else(|| JsNativeError::typ().with_message("not a Counter"))?;
        Ok(counter.count)
    }
}

impl Class for Counter {
    const NAME: &'static str = "Counter";
    const LENGTH: usize = 1;

    fn data_constructor(_: &JsValue, args: &[JsValue], _: &mut Context<'_>) -> JsResult<Self> {
        match args.first().and_then(JsValue::as_i32) {
            Some(count) => Ok(Counter { count }),
            None => Err(JsNativeError::range().with_message("no count").into()),
        }
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let get = NativeFunction::from_fn_ptr(|this, _, _| Counter::read(this).map(JsValue::from));
        class.accessor(
            js_string!("count"),
            Some(get.to_js_function(&realm)),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("next"),
            0,
            NativeFunction::from_fn_ptr(|this, _, _| Ok((Counter::read(this)? + 1).into())),
        );
        Ok(())
    }
}

#[test]
fn a_native_class_holds_rust_data() {
    let mut context = Context::default();
    assert!(Counter::from_data(Counter { count: 0 }, &mut context).is_err());
    context.register_global_class::<Counter>().unwrap();
    assert!(context.register_global_class::<Counter>().is_err());
    assert_eq!(
        text(
            &mut context,
            "var c = new Counter(4); [c.count, c.next(), c instanceof Counter, Counter.length, Counter.name].join()"
        ),
        "4,5,true,1,Counter"
    );
    assert_eq!(
        text(
            &mut context,
            "class Sub extends Counter {}; var s = new Sub(1); [s instanceof Sub, s instanceof Counter, s.next()].join()"
        ),
        "true,true,2"
    );
    for (source, name) in [
        ("new Counter()", "RangeError"),
        ("Counter(1)", "TypeError"),
        ("Counter.prototype.next.call({})", "TypeError"),
    ] {
        let script = format!("try {{ {source}; 'none' }} catch (e) {{ e.name }}");
        assert_eq!(text(&mut context, &script), name, "{source}");
    }
    let object = eval(&mut context, "c").as_object().unwrap();
    assert_eq!(object.downcast_ref::<Counter>().unwrap().count, 4);

    let made = Counter::from_data(Counter { count: 7 }, &mut context).unwrap();
    context
        .register_global_property(js_string!("made"), made, Attribute::all())
        .unwrap();
    context.collect_garbage();
    assert_eq!(
        text(&mut context, "[made.count, made instanceof Counter].join()"),
        "7,true"
    );
}

#[test]
fn a_host_match_leaves_the_legacy_regexp_properties() {
    let mut context = Context::default();
    eval(&mut context, "/(b)/.exec('abc')");
    let exec = NativeFunction::from_fn_ptr(Context::unrecorded_regexp_exec)
        .to_js_function(context.realm());
    let run = eval(&mut context, "(exec) => exec.call(/(y)/, 'xyz')[1]");
    let found = run
        .as_callable()
        .unwrap()
        .call(&JsValue::undefined(), &[exec.into()], &mut context)
        .unwrap();
    assert_eq!(found, JsValue::from(js_string!("y")));
    assert_eq!(
        text(&mut context, "[RegExp.$1, RegExp.input].join()"),
        "b,abc"
    );
}

#[test]
fn recursion_through_bind_takes_no_native_stack() {
    let mut context = Context::default();
    assert_eq!(
        text(
            &mut context,
            "function g(a, n) { return n ? a + g.call(this, a, n - 1) : this.x } \
             var f = g.bind({ x: 1 }, 1); function h(n) { return n ? h2(n - 1) : f(2) } \
             var h2 = h.bind(null).bind(7); \
             function r(a, b, n) { return n ? s(n - 1) : a + b + arguments.length } \
             var s = r.bind(null, 'a').bind(null, 'b'); String([h(30000), s(30000)])"
        ),
        "3,ab3"
    );
}

/// A host object that holds itself, as an event target that is its own listener.
#[derive(Trace, JsData)]
struct Ring {
    itself: RefCell<Option<JsObject>>,
    #[unsafe_ignore_trace]
    finalized: Rc<Cell<u32>>,
    #[unsafe_ignore_trace]
    _owned: Rc<()>,
}

impl Finalize for Ring {
    fn finalize(&self) {
        self.finalized.set(self.finalized.get() + 1);
    }
}

#[test]
fn a_dropped_context_frees_rings_of_host_objects() {
    let (finalized, owned) = (Rc::new(Cell::new(0)), Rc::new(()));
    let ring = |context: &mut Context<'_>, name: &str| {
        let object = JsObject::from_proto_and_data(
            None,
            Ring {
                itself: RefCell::default(),
                finalized: Rc::clone(&finalized),
                _owned: Rc::clone(&owned),
            },
        );
        context
            .register_global_property(js_string!(name), object.clone(), Attribute::all())
            .unwrap();
        let data = object.downcast_ref::<Ring>().unwrap();
        *data.itself.borrow_mut() = Some(object.clone());
        drop(data);
        object
    };

    let mut context = Context::default();
    ring(&mut context, "one");
    // A ring of two, and a function that holds the object it is a property of.
    let (a, b) = (ring(&mut context, "a"), ring(&mut context, "b"));
    *a.downcast_ref::<Ring>().unwrap().itself.borrow_mut() = Some(b.clone());
    *b.downcast_ref::<Ring>().unwrap().itself.borrow_mut() = Some(a.clone());
    let method = NativeFunction::from_copy_closure_with_captures(
        |_, _, held: &JsObject, _| Ok(held.clone().into()),
        a.clone(),
    )
    .to_js_function(context.realm());
    a.set(js_string!("method"), method, true, &mut context)
        .unwrap();
    drop((a, b));
    assert_eq!(text(&mut context, "String(a.method() === a)"), "true");
    context.collect_garbage();
    assert_eq!((finalized.get(), Rc::strong_count(&owned)), (0, 4));
    drop(context);
    assert_eq!((finalized.get(), Rc::strong_count(&owned)), (3, 1));
}

#[test]
fn a_long_wide_string_passed_again_is_the_same_text() {
    let mut context = Context::default();
    let texts: Vec<_> = (0..6)
        .map(|n| {
            js_string!(format!(
                "{n}: {} – é 🦀 {}",
                "x".repeat(2000),
                "y".repeat(n)
            ))
        })
        .collect();
    thread_local! {
        static TEXTS: RefCell<Vec<boa_engine::JsString>> = const { RefCell::new(Vec::new()) };
    }
    TEXTS.set(texts.clone());
    // More texts than are kept, each asked for several times, with
    // collections between, and with texts nobody else holds.
    let give = NativeFunction::from_fn_ptr(|_, args, context| {
        let n = args[0].to_number(context)? as usize;
        Ok(TEXTS.with_borrow(|texts| texts[n].clone()).into())
    });
    context
        .register_global_builtin_callable(js_string!("give"), 1, give)
        .unwrap();
    for round in 0..3 {
        for (n, expected) in texts.iter().enumerate() {
            for _ in 0..3 {
                let got = eval(&mut context, &format!("give({n})"));
                assert_eq!(
                    got.as_string().as_ref(),
                    Some(expected),
                    "round {round}, text {n}"
                );
            }
            let length = eval(&mut context, &format!("(give({n}) + give({n})).length"));
            assert_eq!(
                length.to_number(&mut context).unwrap() as usize,
                2 * expected.len()
            );
        }
        let alone = js_string!(format!("{round}–{}", "z".repeat(3000)));
        let got = context
            .global_object()
            .get(js_string!("String"), &mut context)
            .and_then(|string| {
                let string = string.as_callable().unwrap().clone();
                string.call(&JsValue::undefined(), &[alone.into()], &mut context)
            })
            .unwrap();
        assert_eq!(got.as_string().unwrap().len(), 3002);
        context.collect_garbage();
    }
}

#[test]
fn text_becomes_the_same_units_however_wide_it_is() {
    for text in [
        "",
        "plain",
        "é",
        "aé",
        "éa",
        "a–b",
        "–",
        "🦀",
        "ab🦀🦀cd–é e",
        "日本語 and ASCII 日本",
    ] {
        let units: Vec<u16> = text.encode_utf16().collect();
        let made = js_string!(text);
        assert_eq!(made.iter().collect::<Vec<_>>(), units, "{text}");
        assert_eq!(made.to_std_string().unwrap(), text);
    }
}

/// A list whose elements are its indices, doubled.
#[derive(JsData, Trace, Finalize)]
struct Doubled(u32);

struct DoubledTraps;

impl boa_engine::traps::HostTraps for DoubledTraps {
    fn get(
        &self,
        target: &boa_engine::traps::Target,
        key: &PropertyKey,
        _: &mut Context,
    ) -> JsResult<boa_engine::traps::Answer> {
        use boa_engine::traps::Answer;
        let list = target.downcast_ref::<Doubled>().expect("the list");
        Ok(match key {
            PropertyKey::Index(i) if i.get() < list.0 => Answer::Value((i.get() * 2).into()),
            PropertyKey::Index(_) => Answer::Value(JsValue::undefined()),
            PropertyKey::String(name) if *name == js_string!("trapped") => Answer::Trap,
            PropertyKey::String(name) if *name == js_string!("broken") => {
                return Err(JsNativeError::range().with_message("broken").into());
            }
            _ => Answer::Target,
        })
    }

    fn set(
        &self,
        _: &boa_engine::traps::Target,
        key: &PropertyKey,
        _: &JsValue,
        _: &mut Context,
    ) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }
}

#[test]
fn a_host_answers_for_its_proxies_before_their_traps() {
    let mut context = Context::default();
    let context = &mut context;
    let handler = context.host_handler(Rc::new(DoubledTraps)).unwrap();
    let trap = eval(context, "(t, k, r) => 'trap ' + k");
    handler
        .create_data_property_or_throw(js_string!("get"), trap, context)
        .unwrap();
    let prototype = eval(context, "globalThis.P = { get me() { return this; } }; P")
        .as_object()
        .unwrap();
    let target = JsObject::from_proto_and_data(prototype, Doubled(3));
    let proxy = context.host_proxy(&target, &handler).unwrap();
    let data = context.host_target(&proxy).unwrap();
    assert_eq!(data.downcast_ref::<Doubled>().unwrap().0, 3);
    assert!(context.host_target(&target).is_none());
    let global = context.global_object();
    global
        .create_data_property_or_throw(js_string!("list"), proxy, context)
        .unwrap();
    let result = text(
        context,
        "'use strict';
         const refused = f => { try { f(); return 'done'; } catch (e) { return e.name; } };
         const child = Object.create(list);
         const twice = new Proxy(list, {});
         const { proxy: revoked, revoke } = Proxy.revocable({}, {});
         list.own = 7;
         [list[1], list[3], list.trapped, list.me === list, list.own, refused(() => list.broken),
          refused(() => { list[0] = 1; }), Reflect.set(list, 0, 1), child[1], child.own,
          twice.trapped, 1 in list, 'own' in list].join()",
    );
    // An object that inherits from the proxy is another receiver: only the handler answers it.
    assert_eq!(
        result,
        "2,,trap trapped,true,7,RangeError,TypeError,false,trap 1,trap own,trap trapped,false,true"
    );
    let plain = eval(context, "new Proxy({}, {})").as_object().unwrap();
    assert!(context.host_target(&plain).is_none());
}

#[test]
fn a_quick_getter_answers_or_leaves_it_to_the_function() {
    let mut context = Context::default();
    let context = &mut context;
    let slow = Rc::new(Cell::new(0));
    context.insert_data(Rc::clone(&slow));
    let getter = NativeFunction::from_fn_ptr(|this, _, context| {
        let slow = Rc::clone(context.get_data::<Rc<Cell<i32>>>().unwrap());
        slow.set(slow.get() + 1);
        let this = this
            .object()
            .and_then(|this| this.downcast_ref::<Doubled>());
        let this = this.ok_or_else(|| JsNativeError::typ().with_message("not a list"))?;
        Ok(JsString::from(format!("slow {}", this.0)).into())
    })
    .with_quick(|this, reply| {
        let this = this.downcast_ref::<Doubled>()?;
        match this.0 {
            0 => Some(reply.null()),
            1 => Some(reply.bool(true)),
            2 => Some(reply.int(-2)),
            3 => reply.text("tre \u{e5}\u{1f600}"),
            _ => None,
        }
    })
    .to_js_function(context.realm());
    let global = context.global_object();
    global
        .create_data_property_or_throw(js_string!("get"), getter, context)
        .unwrap();
    for i in 0..5 {
        let object = JsObject::from_proto_and_data(None, Doubled(i));
        global
            .create_data_property_or_throw(JsString::from(format!("o{i}")), object, context)
            .unwrap();
    }
    let answers = text(
        context,
        "const call = o => { try { return get.call(o) } catch (e) { return e.name } };
         JSON.stringify([o0, o1, o2, o3, o4, {}, 7].map(call))",
    );
    assert_eq!(
        answers,
        "[null,true,-2,\"tre \u{e5}\u{1f600}\",\"slow 4\",\"TypeError\",\"TypeError\"]"
    );
    assert_eq!(slow.get(), 3);
}

/// Bytes the host lends to script, as a WebAssembly memory does.
#[test]
fn a_held_buffer_is_the_hosts() {
    let context = &mut Context::default();
    let buffer = JsArrayBuffer::held(vec![1, 2, 3, 4], context).unwrap();
    let global = context.global_object();
    global
        .create_data_property_or_throw(js_string!("b"), buffer.clone(), context)
        .unwrap();
    let run = |context: &mut Context<'_>, source: &str| text(context, source);
    assert_eq!(
        run(
            context,
            "var v = new Uint8Array(b); v[0] = 9; `${v} ${b.byteLength}`"
        ),
        "9,2,3,4 4"
    );
    // Script cannot take the bytes away from the host.
    for take in [
        "b.transfer()",
        "b.transferToFixedLength()",
        "b.transferToImmutable()",
    ] {
        let source = format!("try {{ {take}; 'taken' }} catch (e) {{ e.name + v.length }}");
        assert_eq!(run(context, &source), "TypeError4");
    }
    assert!(buffer.detach(context).is_err());
    let mut bytes = Vec::new();
    assert!(buffer.exchange(&mut bytes, context));
    assert_eq!(bytes, [9, 2, 3, 4]);
    bytes[1] = 7;
    assert!(buffer.exchange(&mut bytes, context));
    assert!(bytes.is_empty());
    assert_eq!(run(context, "`${v}`"), "9,7,3,4");
    buffer.reclaim(context);
    assert_eq!(
        run(
            context,
            "v[0] = 1; `${b.byteLength} ${b.detached} ${v.length} ${v[0]}`"
        ),
        "0 true 0 undefined"
    );
    // Neither is any other buffer the host's.
    let other = JsArrayBuffer::new(2, context).unwrap();
    assert!(!other.exchange(&mut bytes, context));
    other.reclaim(context);
    assert_eq!(other.byte_length(context), 2);
}

/// Every browser names the zone, and pages read it without asking whether it is there. The name
/// is that of the offset.
#[test]
fn a_date_names_its_time_zone() {
    let context = &mut Context::default();
    let source = r"
        const d = new Date(0), text = `${d}`, offset = d.getTimezoneOffset();
        const [, sign, hours, minutes, name] = /GMT([+-])(\d\d)(\d\d) \((.*)\)$/.exec(text);
        const said = offset ? `GMT${sign}${hours}:${minutes}` : 'Coordinated Universal Time';
        [name === said, text.endsWith(d.toTimeString()), /[(]/.test(d.toDateString()),
         Date.parse(text), /[(]/.test(d.toUTCString()), `${new Date(NaN)}`].join()";
    assert_eq!(
        text(context, source),
        "true,true,false,0,false,Invalid Date"
    );
}

/// Notes where reactions are registered and what they are called with.
#[derive(Default)]
struct Reactions(RefCell<Vec<String>>);

impl HostHooks for Reactions {
    fn register_job_callback(
        &self,
        callback: &JobCallback,
        context: &mut Context<'_>,
    ) -> Option<Rc<dyn Any>> {
        let function = callback.callback(context);
        let name = function.get(js_string!("name"), context).unwrap();
        let name = name.as_string().unwrap().to_std_string_escaped();
        let running = context.running_file();
        let mut log = self.0.borrow_mut();
        log.push(format!("{name} from {running:?}"));
        (name != "ignored").then(|| Rc::new(log.len()) as Rc<dyn Any>)
    }

    fn enter_job_callback(
        &self,
        callback: &JobCallback,
        registered: &dyn Any,
        context: &mut Context<'_>,
    ) {
        let number: &usize = registered.downcast_ref().unwrap();
        let file = callback.file(context);
        assert!(context.running_file().is_none());
        self.0.borrow_mut().push(format!("{number} in {file:?}"));
    }
}

#[test]
fn hooks_hear_of_promise_reactions() {
    let hooks = Rc::new(Reactions::default());
    let mut context = ContextBuilder::new()
        .host_hooks(Rc::clone(&hooks))
        .build()
        .unwrap();
    let mut run = |path: &str, source: &str| {
        let source = Source::from_bytes(source).with_path(std::path::Path::new(path));
        context.eval(source).unwrap();
        context.run_jobs().unwrap();
        std::mem::take(&mut *hooks.0.borrow_mut())
    };
    let heard = run(
        "a.js",
        "var log = [], named = function named(v) { log.push(v) };
         const p = Promise.resolve(1);
         p.then(named, function other() {}).then().then(undefined, function rejected() {});
         p.then(function ignored(v) { log.push(v) });",
    );
    assert_eq!(
        heard,
        [
            "named from Some(\"a.js\")",
            "rejected from Some(\"a.js\")",
            "ignored from Some(\"a.js\")",
            "1 in Some(\"a.js\")",
        ]
    );
    let heard = run(
        "b.js",
        "(0, eval)(\"var made = function made(v) { throw v }\");
         Promise.resolve(2).then(named).then(made).catch(Math.abs);
         Promise.resolve({ then(resolve) { log.push(typeof resolve); resolve() } });
         Promise.resolve(3).then(named.bind(null));",
    );
    assert_eq!(
        heard,
        [
            "named from Some(\"b.js\")",
            "made from Some(\"b.js\")",
            "abs from Some(\"b.js\")",
            "then from Some(\"b.js\")",
            "bound named from Some(\"b.js\")",
            "1 in Some(\"a.js\")",
            "4 in Some(\"b.js\")",
            "5 in None",
            "2 in None",
            "3 in None",
        ]
    );
    assert_eq!(text(&mut context, "log.join()"), "1,1,2,function,3");
}
