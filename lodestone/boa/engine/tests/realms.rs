//! Several contexts in one engine ([`Context::create_realm`]).
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_engine::builtins::promise::{OperationType, Promise};
use boa_engine::context::{ContextBuilder, HostHooks, RealmHandle};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::realm::Realm;
use boa_engine::traps::{Answer, HostTraps, Target};
use boa_engine::{
    Context, JsNativeError, JsObject, JsResult, JsString, JsValue, NativeFunction, Source,
    js_string,
};

fn text(context: &mut Context<'_>, source: &str) -> String {
    let value = context
        .eval(Source::from_bytes(source))
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    value.to_string(context).unwrap().to_std_string_escaped()
}

fn set(context: &mut Context<'_>, name: &'static str, value: impl Into<JsValue>) {
    context
        .register_global_property(js_string!(name), value, Attribute::all())
        .unwrap();
}

/// Hooks that forbid `eval` or not, and note the rejections they hear of.
#[derive(Default)]
struct Policy {
    no_eval: Cell<bool>,
    rejections: RefCell<Vec<String>>,
}

impl HostHooks for Policy {
    fn ensure_can_compile_strings(
        &self,
        _: Realm,
        _: &[JsString],
        _: &JsString,
        _: bool,
        _: &mut Context<'_>,
    ) -> JsResult<()> {
        if self.no_eval.get() {
            return Err(JsNativeError::eval().with_message("no").into());
        }
        Ok(())
    }

    fn code_for_eval(
        &self,
        argument: &JsValue,
        context: &mut Context<'_>,
    ) -> JsResult<Option<JsString>> {
        let code = argument
            .as_object()
            .unwrap()
            .get(js_string!("code"), context)?;
        Ok(code.as_string())
    }

    fn promise_rejection_tracker(
        &self,
        _: &JsObject<Promise>,
        operation: OperationType,
        context: &mut Context<'_>,
    ) {
        let name = name_of(context);
        self.rejections
            .borrow_mut()
            .push(format!("{name} {operation:?}"));
    }
}

struct Name(&'static str);

fn name_of(context: &Context<'_>) -> &'static str {
    context.get_data::<Name>().map_or("none", |name| name.0)
}

/// Two contexts, `a` and `b`, each with its name as data, a function `name`
/// that reads it, and the other's global object as `other`.
fn two(policies: [Rc<Policy>; 2]) -> (Context<'static>, RealmHandle) {
    let [first, second] = policies;
    let context = ContextBuilder::new().host_hooks(first).build().unwrap();
    let mut context = context;
    let handle = context
        .create_realm(ContextBuilder::new().host_hooks(second))
        .unwrap();
    let set_up = |context: &mut Context<'_>, name| {
        context.insert_data(Name(name));
        let body =
            NativeFunction::from_fn_ptr(
                |_, _, context| Ok(JsString::from(name_of(context)).into()),
            );
        context
            .register_global_builtin_callable(js_string!("name"), 0, body)
            .unwrap();
        context.global_object()
    };
    let main = set_up(&mut context, "a");
    let global = context
        .in_realm(&handle, |context| {
            set(context, "other", main);
            set_up(context, "b")
        })
        .unwrap();
    set(&mut context, "other", global);
    (context, handle)
}

#[test]
fn each_has_its_own_globals_builtins_and_data() {
    let (mut context, handle) = two(Default::default());
    let source = "var x = name(); [x, other.name(), other.Array === Array, other.name.call(1),
        Reflect.apply(other.name, null, []), other.eval('name()'), (0, eval)('name()'),
        new other.Array() instanceof Array, other.Function('return name()')(),
        [1].map(other.name), other.x].join()";
    assert_eq!(text(&mut context, source), "a,b,false,b,b,b,a,false,b,b,");
    let inner = context.in_realm(&handle, |context| text(context, source));
    assert_eq!(inner.unwrap(), "b,a,false,a,a,a,b,false,a,a,a");
    assert_eq!(name_of(&context), "a");
    // A handle is of its own engine only, and does not keep it.
    let mut stranger = Context::default();
    assert!(stranger.in_realm(&handle, |_| ()).is_none());
    drop(context);
    assert!(stranger.in_realm(&handle, |_| ()).is_none());
}

#[test]
fn objects_and_errors_go_from_one_to_the_other() {
    let (mut context, _) = two(Default::default());
    assert_eq!(
        text(
            &mut context,
            "other.keep = {n: 1}; other.keep.n++;
            const caught = [];
            try { other.eval('null.x') } catch (e) { caught.push(e instanceof TypeError, e instanceof other.TypeError) }
            try { other.eval('throw other.keep = [name()]') } catch (e) { caught.push(e === keep, e[0]) }
            [other.eval('keep.n'), ...caught].join()"
        ),
        "2,false,true,true,b"
    );
}

#[test]
fn a_context_can_be_made_and_entered_inside_a_host_function() {
    let (mut context, handle) = two(Default::default());
    let made = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&made);
    let body = NativeFunction::from_copy_closure_with_captures(
        |_, _, captures: &Captured, context| {
            let handle = context.create_realm(ContextBuilder::new())?;
            let global = context
                .in_realm(&handle, |context| {
                    context.insert_data(Name("c"));
                    context.eval(Source::from_bytes("var made = [1, 2]"))?;
                    Ok::<_, boa_engine::JsError>(context.global_object())
                })
                .expect("the same engine")?;
            assert_ne!(name_of(context), "c");
            captures.0.replace(Some(handle));
            Ok(global.into())
        },
        Captured(slot),
    );
    context
        .register_global_builtin_callable(js_string!("make"), 0, body)
        .unwrap();
    assert_eq!(
        text(
            &mut context,
            "const c = make(); c.made.push(3); c.made.join() + name()"
        ),
        "1,2,3a"
    );
    let handle_c = made.take().unwrap();
    let nested = context.in_realm(&handle, |context| {
        context.in_realm(&handle_c, |context| text(context, "made.length"))
    });
    assert_eq!(nested.flatten().as_deref(), Some("3"));
}

#[derive(Clone, boa_engine::Trace, boa_engine::Finalize)]
struct Captured(#[unsafe_ignore_trace] Rc<RefCell<Option<RealmHandle>>>);

#[test]
fn a_context_made_inside_a_host_function_is_the_hosts_after_it() {
    thread_local!(static MADE: RefCell<Option<RealmHandle>> = const { RefCell::new(None) });
    /// What a host has of a context by value, whoever has the engine.
    struct Held<'a>(Context<'a>);
    let mut context = Context::default();
    let make = NativeFunction::from_fn_ptr(|_, _, context| {
        let handle = context.create_realm(ContextBuilder::new())?;
        let global = context.in_realm(&handle, |context| {
            let mut held = Held(context.reborrow());
            assert!(held.0.take_engine().is_none(), "the script has it");
            held.0.insert_data(Name("inner"));
            set(&mut held.0, "x", 7);
            held.0.global_object()
        });
        MADE.set(Some(handle));
        Ok(global.map_or_else(JsValue::undefined, Into::into))
    });
    let name = js_string!("make");
    context
        .register_global_builtin_callable(name, 0, make)
        .unwrap();
    assert_eq!(text(&mut context, "make().x"), "7");
    let handle = MADE.take().unwrap();
    let mut inner = Context::of_realm(&handle).unwrap();
    inner.set_engine(context.take_engine().unwrap());
    assert_eq!(name_of(&inner), "inner");
    assert_eq!(text(&mut inner, "x + typeof make"), "7undefined");
}

#[test]
fn compiling_strings_and_rejections_go_by_the_context_they_happen_in() {
    let policies = [Rc::new(Policy::default()), Rc::new(Policy::default())];
    policies[1].no_eval.set(true);
    let (mut context, _) = two(policies.clone());
    assert_eq!(
        text(
            &mut context,
            "const caught = [eval('1')];
            for (const f of [() => other.eval('1'), () => other.Function('1'), () => other.run()])
                try { caught.push(f()) } catch (e) { caught.push(e.name, e instanceof other.EvalError) }
            caught.join()"
        ),
        "1,EvalError,true,EvalError,true,TypeError,false"
    );
    context
        .eval(Source::from_bytes(
            "other.Promise.reject(1); Promise.reject(2)",
        ))
        .unwrap();
    assert_eq!(*policies[0].rejections.borrow(), ["a Reject"]);
    assert_eq!(*policies[1].rejections.borrow(), ["b Reject"]);
}

/// Answers `who` with the name of the context it runs in.
struct Who;

impl HostTraps for Who {
    fn get(&self, _: &Target, key: &PropertyKey, context: &mut Context<'_>) -> JsResult<Answer> {
        if *key != PropertyKey::from(js_string!("who")) {
            return Ok(Answer::Target);
        }
        let own = context.global_object().get(js_string!("mark"), context)?;
        let name = JsString::from(name_of(context));
        let both = format!(
            "{}{}",
            name.to_std_string_escaped(),
            own.to_string(context)?.to_std_string_escaped()
        );
        Ok(Answer::Value(JsString::from(both).into()))
    }

    fn set(
        &self,
        _: &Target,
        _: &PropertyKey,
        _: &JsValue,
        context: &mut Context<'_>,
    ) -> JsResult<Option<bool>> {
        Ok(Some(name_of(context) == "b"))
    }
}

#[test]
fn a_proxys_host_answers_in_its_own_context() {
    let (mut context, handle) = two(Default::default());
    set(&mut context, "mark", 1);
    let proxy = context.in_realm(&handle, |context| {
        set(context, "mark", 2);
        let handler = context.host_handler(Rc::new(Who)).unwrap();
        let target = JsObject::with_object_proto(context.intrinsics());
        context.host_proxy(&target, &handler).unwrap()
    });
    set(&mut context, "p", proxy.unwrap());
    assert_eq!(
        text(
            &mut context,
            "p.x = 1; [p.who, Reflect.set(p, 'y', 1), name()].join()"
        ),
        "b2,true,a"
    );
}

#[test]
fn jobs_run_in_the_context_that_made_them() {
    let (mut context, handle) = two(Default::default());
    context
        .eval(Source::from_bytes(
            "var log = []; Promise.resolve().then(() => log.push(name()));
            other.eval(`Promise.resolve().then(() => other.log.push(name()))`);
            Promise.resolve().then(other.name).then(n => log.push(n));",
        ))
        .unwrap();
    context.run_jobs().unwrap();
    assert_eq!(text(&mut context, "log.join()"), "a,b,b");
    // Also when the other context's code is all that ran.
    context.in_realm(&handle, |context| {
        text(
            context,
            "Promise.resolve().then(() => other.log.push(1)); 0",
        )
    });
    context.run_jobs().unwrap();
    assert_eq!(text(&mut context, "log.join()"), "a,b,b,1");
}

#[test]
fn one_deadline_stops_them_all_and_the_next_entry_goes_on() {
    let (mut context, handle) = two(Default::default());
    context
        .eval(Source::from_bytes("function spin() { for (;;); }"))
        .unwrap();
    for source in ["spin()", "other.spin()"] {
        context.set_deadline(Some(Instant::now() + Duration::from_millis(20)));
        let stopped = context.in_realm(&handle, |context| {
            context
                .eval(Source::from_bytes("function spin() { for (;;); }"))
                .unwrap();
            context
                .eval(Source::from_bytes(&format!(
                    "try {{ {source} }} catch {{ for (;;); }}"
                )))
                .unwrap_err()
                .to_string()
        });
        assert!(stopped.unwrap().contains("nterrupt"));
        context.set_deadline(None);
        assert_eq!(text(&mut context, "name()"), "a");
        let inner = context.in_realm(&handle, |context| text(context, "name()"));
        assert_eq!(inner.as_deref(), Some("b"));
    }
}

/// Counts the drops of a context's host data.
struct Dropped(Rc<Cell<usize>>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

struct Holds(JsObject);

#[derive(Clone, boa_engine::Trace, boa_engine::Finalize)]
struct HeldBy(#[unsafe_ignore_trace] Rc<Holds>);

#[test]
fn released_contexts_are_collected() {
    let mut context = Context::default();
    let dropped = Rc::new(Cell::new(0));
    let mut sizes = Vec::new();
    // As many as one page would hardly make; each a frame that came and went.
    let rounds = if cfg!(debug_assertions) { 60 } else { 1000 };
    for round in 0..rounds {
        let handle = context.create_realm(ContextBuilder::new()).unwrap();
        let global = context.in_realm(&handle, |context| {
            context.insert_data(Dropped(Rc::clone(&dropped)));
            // What the host holds of a context does not keep it.
            let global = context.global_object();
            context.insert_data(Holds(global.clone()));
            let captured = NativeFunction::from_copy_closure_with_captures(
                |_, _, held: &HeldBy, _| Ok(held.0.0.clone().into()),
                HeldBy(Rc::new(Holds(global))),
            );
            context
                .register_global_callable(js_string!("captured"), 0, captured)
                .unwrap();
            text(
                context,
                "class A { #x = 1; static f(a) { return /a+(b)/g.exec(a) } };
                 var held = [new A, A, () => arguments, new Proxy({}, {}), Symbol('x')];
                 Promise.resolve(A).then(a => { held.push(a.f('aab')) });
                 (function () { return arguments })(1);
                 async function g() { await 1; await new Promise(() => {}) } g(); held.length",
            );
            context.global_object()
        });
        set(&mut context, "last", global.unwrap());
        context.run_jobs().unwrap();
        assert_eq!(text(&mut context, "last.held.length"), "6");
        context.release_realm(&handle);
        if round % 10 == 9 {
            context.collect_garbage();
            assert!(dropped.get() >= round, "{} of {round}", dropped.get());
            sizes.push(context.heap_bytes());
        }
    }
    text(&mut context, "last = null; 0");
    context.collect_garbage();
    assert_eq!(dropped.get(), rounds);
    // The first rounds learn how much room to leave.
    let (early, last) = (sizes[1], sizes[sizes.len() - 1]);
    assert!(last < early + early / 10, "{sizes:?}");
}

#[test]
fn what_is_held_of_a_released_context_works_on() {
    let (mut context, handle) = two(Default::default());
    context
        .eval(Source::from_bytes(
            "var f = other.eval(`
                var count = 0;
                (function (x) { count++; return [name(), /b/.test('abc'), new Map([[x, count]]).get(x),
                    x instanceof Array, (() => typeof arguments)(), [3, 1].sort().join('')].join() })`);
            var waiting = other.eval(`new Promise(done => { globalThis.done = done })`), done = other.done;
            waiting.then(value => { log = name() + value });
            var log, then = other.Promise.resolve(1).then(other.eval('x => `b${x}`'));
            then.then(value => { log2 = value }); var log2;
            other = null",
        ))
        .unwrap();
    context.release_realm(&handle);
    for round in 1..4 {
        context.collect_garbage();
        // New contexts do not take its place.
        let other = context.create_realm(ContextBuilder::new()).unwrap();
        context.in_realm(&other, |context| text(context, "var count = 9; [1].join()"));
        context.release_realm(&other);
        assert_eq!(
            text(&mut context, "f([])"),
            format!("b,true,{round},false,object,13")
        );
    }
    context.run_jobs().unwrap();
    text(&mut context, "f = null; done(7); 0");
    context.collect_garbage();
    context.run_jobs().unwrap();
    assert_eq!(text(&mut context, "log + log2"), "a7b1");
    // Then it goes.
    let held = context.eval(Source::from_bytes("done")).unwrap();
    let lost = context.in_realm(&handle, |context| context.eval(Source::from_bytes("done")));
    let lost = lost.unwrap().unwrap().as_object().unwrap();
    text(&mut context, "waiting = done = then = null; 0");
    context.collect_garbage();
    assert!(context.in_realm(&handle, |_| ()).is_some());
    drop(held);
    context.collect_garbage();
    let refused = lost.get(js_string!("name"), &mut context).unwrap_err();
    assert!(refused.to_string().starts_with("TypeError"));
    drop(lost);
    assert!(context.in_realm(&handle, |_| ()).is_none());
    assert_eq!(text(&mut context, "name()"), "a");
}

#[test]
fn a_context_can_be_released_while_it_runs() {
    let (mut context, handle) = two(Default::default());
    let slot = Rc::new(RefCell::new(Some(handle.clone())));
    let body = NativeFunction::from_copy_closure_with_captures(
        |_, _, captures: &Captured, context| {
            let handle = captures.0.take().expect("once");
            context.release_realm(&handle);
            context.collect_garbage();
            Ok(JsString::from(name_of(context)).into())
        },
        Captured(slot),
    );
    context
        .register_global_builtin_callable(js_string!("release"), 0, body)
        .unwrap();
    let source = "const f = other.release, g = () => 1; other = null; f() + name() + g()";
    let inner = context.in_realm(&handle, |context| text(context, source));
    assert_eq!(inner.as_deref(), Some("ab1"));
    context.eval(Source::from_bytes("other = null")).unwrap();
    context.collect_garbage();
    assert!(context.in_realm(&handle, |_| ()).is_none());
}

#[test]
fn the_host_moves_the_engine_between_contexts() {
    let (mut context, handle) = two(Default::default());
    let mut inner = Context::of_realm(&handle).unwrap();
    assert!(context.has_engine() && !inner.has_engine());
    assert_eq!(name_of(&inner), "b");
    let kept = context
        .eval(Source::from_bytes(
            "Promise.resolve().then(() => { log = name() }); var log; ({ x: 1 })",
        ))
        .unwrap();
    inner.set_engine(context.take_engine().unwrap());
    assert!(context.take_engine().is_none());
    assert!(!context.has_engine() && inner.has_engine());
    assert_eq!(
        text(&mut inner, "var y = 2; name() + other.name() + other.y"),
        "baundefined"
    );
    // Its objects and jobs came along.
    let object = kept.as_object().unwrap();
    assert_eq!(
        object.get(js_string!("x"), &mut inner).unwrap(),
        JsValue::from(1)
    );
    inner.run_jobs().unwrap();
    // Also the contexts made meanwhile share it.
    let third = inner.create_realm(ContextBuilder::new()).unwrap();
    assert_eq!(
        inner
            .in_realm(&third, |context| text(context, "typeof name"))
            .unwrap(),
        "undefined"
    );
    inner.set_deadline(Some(Instant::now() + Duration::from_millis(20)));
    assert!(inner.eval(Source::from_bytes("for (;;);")).is_err());
    inner.set_deadline(None);
    context.set_engine(inner.take_engine().unwrap());
    assert_eq!(
        text(&mut context, "log + other.y + typeof y"),
        "a2undefined"
    );
    // An engine goes with the context that has it; the others then have none.
    // The engine can be nobody's, and makes and drops contexts then too.
    let mut engine = context.take_engine().unwrap();
    let made = engine.create_context(ContextBuilder::new());
    let mut made = made.unwrap();
    made.insert_data(Name("c"));
    made.set_engine(engine);
    assert_eq!(text(&mut made, "typeof other"), "undefined");
    let mut engine = made.take_engine().unwrap();
    engine.release_realm(&made.realm_handle());
    assert_eq!(name_of(&made), "c");
    context.set_engine(engine);
    context.collect_garbage();
    assert_eq!(text(&mut context, "name()"), "a");
    // It goes with the context that has it.
    drop(context);
    assert!(!inner.has_engine() && !made.has_engine());
    drop((inner, made, kept));
}

#[test]
#[should_panic(expected = "the engine is with another context")]
fn a_context_without_the_engine_runs_nothing() {
    let (_context, handle) = two(Default::default());
    let _ = Context::of_realm(&handle)
        .unwrap()
        .eval(Source::from_bytes("1"));
}

/// A name for the global object of another context, or a stand-in for it.
struct Window(Rc<RefCell<Option<JsObject>>>);

impl HostTraps for Window {
    fn get(&self, _: &Target, _: &PropertyKey, _: &mut Context) -> JsResult<Answer> {
        Ok(Answer::Trap)
    }

    fn is_name(&self) -> bool {
        true
    }

    fn stands_for(&self, context: &mut Context) -> JsResult<Option<JsObject>> {
        match &*self.0.borrow() {
            Some(object) => Ok(Some(object.clone())),
            // One for each context that asks.
            None => {
                let made = context.eval(Source::from_bytes("({ stub: name() })"))?;
                Ok(made.as_object())
            }
        }
    }
}

#[test]
fn a_name_stands_for_one_window_after_another() {
    let (mut context, handle) = two(Default::default());
    let global = context.in_realm(&handle, |context| context.global_object());
    let shown = Rc::new(RefCell::new(global.clone()));
    let handler = context
        .host_handler(Rc::new(Window(shown.clone())))
        .unwrap();
    let target = JsObject::with_null_proto();
    let name = context.host_proxy(&target, &handler).unwrap();
    context
        .register_global_property(js_string!("w"), name.clone(), Attribute::all())
        .unwrap();
    context
        .in_realm(&handle, |context| context.set_global_this(&name))
        .unwrap()
        .unwrap();
    assert_eq!(context.stands_for(&name).unwrap(), global);
    assert_eq!(context.stands_for(&target).unwrap(), None);
    // The other's scripts have it for their `this`.
    let source = "w.eval('var fixed = 1; let hidden = 2; this') === w
        && w.eval('globalThis') === w && w.eval('(function () { return this })()') === w
        && w.eval('(() => this)()') === w && w.eval('[1].map(function () { return this })')[0] === w
        && w.eval('eval(\"this\")') === w && new w.Function('return this')() === w";
    assert_eq!(text(&mut context, source), "true");
    // All of what an object can be asked is asked of the window, without the invariants of a
    // proxy: the target has nothing of it.
    let source = "const d = Object.getOwnPropertyDescriptor(w, 'fixed');
        Object.defineProperty(w, 'own', { value: 5 });
        w.set = 6; Reflect.set(w, 'set2', 7);
        const heir = Object.create(w); heir.x = 1;
        [d.configurable, w.own, Object.getOwnPropertyDescriptor(w, 'own').configurable,
         w.eval('set + set2'), 'fixed' in w, 'hidden' in w, delete w.set, 'set' in w,
         Reflect.ownKeys(w).includes('own'), heir.own, 'x' in w, w.name(),
         Object.getPrototypeOf(w) === w.Object.prototype, typeof w, w === w.eval('this'),
         Reflect.isExtensible(w)].join()";
    assert_eq!(
        text(&mut context, source),
        "true,5,false,13,true,false,true,false,true,5,false,b,true,object,true,true"
    );
    // Then for another, and for something that depends on who asks.
    *shown.borrow_mut() = Some(context.global_object());
    assert_eq!(text(&mut context, "w.name() + ('own' in w)"), "afalse");
    *shown.borrow_mut() = None;
    assert_eq!(text(&mut context, "w.stub + w.own"), "aundefined");
    let asked = context.in_realm(&handle, |context| text(context, "this.stub + typeof own"));
    assert_eq!(asked.unwrap(), "bnumber");
}

#[test]
fn a_host_function_knows_whose_script_called() {
    let (mut context, handle) = two(Default::default());
    let caller = NativeFunction::from_copy_closure(|_, _, context| {
        let name = match context.script_realm() {
            Some(realm) => {
                context.in_realm(&realm, |context| context.eval(Source::from_bytes("name()")))
            }
            None => None,
        };
        name.unwrap_or(Ok(JsValue::null()))
    });
    context
        .in_realm(&handle, |context| {
            context.register_global_callable(js_string!("caller"), 0, caller)
        })
        .unwrap()
        .unwrap();
    let source = "var ask = other.caller;
        [ask(), Reflect.apply(ask, 0, []), ask.bind(0)(), other.eval('caller()'),
         [1].map(ask)[0], other.eval('f => f()')(ask), other.eval('f => f()')(() => ask())].join()";
    assert_eq!(text(&mut context, source), "a,a,a,b,a,b,a");
    let ask = context.eval(Source::from_bytes("ask")).unwrap();
    let alone = ask.as_callable().unwrap();
    assert_eq!(
        alone
            .call(&JsValue::undefined(), &[], &mut context)
            .unwrap(),
        JsValue::null()
    );
}

#[test]
fn eval_runs_the_code_its_host_has_for_an_object() {
    let (mut context, _) = two(Default::default());
    let source = "var o = {code: 'typeof here'}, none = {code: 1}, seen = [];
        (() => {
            let here = 1;
            seen.push(eval(o), (0, eval)(o), eval(...[o]), eval.call(null, o), eval(none) === none);
            seen.push(eval({get code() { return 'he' + 're + 1'; }}));
            try { eval({get code() { throw 'thrown'; }}); } catch (e) { seen.push(e); }
            try { (0, eval)({code: '}'}); } catch (e) { seen.push(e.name); }
        })();
        seen.join()";
    assert_eq!(
        text(&mut context, source),
        "number,undefined,number,undefined,true,2,thrown,SyntaxError"
    );
}
