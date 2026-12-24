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
