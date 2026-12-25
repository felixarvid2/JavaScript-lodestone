//! The embedder's part in the language: the specification's host hooks that
//! run while a script does, and what [`NativeCx`] offers an embedder that
//! schedules the jobs itself.
//!
//! [`Host`](crate::host::Host) is the machine (clock, entropy, files). An
//! [`Embedder`] sees the running engine, so its hooks are called only where
//! every value the engine still needs is rooted. What it merely has to hear
//! of, new jobs and rejected promises, waits until it asks.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::any::Any;

use super::{Throw, error};
use crate::embed::NativeCx;
use crate::heap::Heap;
use crate::heap::buffer::ElementKind;
use crate::heap::object::{InternalData, InternalTag, ObjectKind, flags};
use crate::host::RejectionEvent;
use crate::runtime::{Names, Runtime, ThrownSummary};
use crate::value::{ObjectId, StringId, Value};

/// The specification's host hooks with a view of the running engine.
pub trait Embedder {
    /// `HostMakeJobCallback`: what to remember of the moment `callback` was
    /// registered with a promise. With `None`, the callback is called
    /// without [`Self::call_callback`].
    fn register_callback(&self, cx: &mut NativeCx<'_>, callback: Value) -> Option<Rc<dyn Any>> {
        let _ = (cx, callback);
        None
    }

    /// `HostCallJobCallback`.
    fn call_callback(
        &self,
        cx: &mut NativeCx<'_>,
        callback: Value,
        registered: &Rc<dyn Any>,
        this: Value,
        args: &[Value],
    ) -> Result<Value, Throw> {
        let _ = registered;
        cx.call(callback, this, args)
    }

    /// `HostEnsureCanCompileStrings`, with strings.
    fn may_compile_strings(
        &self,
        cx: &mut NativeCx<'_>,
        parameters: &[Value],
        body: Value,
        direct: bool,
    ) -> Result<(), Throw> {
        let _ = (cx, parameters, body, direct);
        Ok(())
    }

    /// `HostGetCodeForEval`: the string `eval` runs when it is called with
    /// the object `argument`. With `None`, `eval` returns the object.
    fn code_for_eval(
        &self,
        cx: &mut NativeCx<'_>,
        argument: Value,
    ) -> Result<Option<Value>, Throw> {
        let _ = (cx, argument);
        Ok(None)
    }

    /// How `stack` shows the source file `file`; `None` leaves it as it is.
    fn shown_file(&self, file: &str) -> Option<ShownFile> {
        let _ = file;
        None
    }

    /// `import()`, from code of the file `referrer`: settle `promise` with
    /// the module's namespace, now or later
    /// ([`NativeCx::resolve_promise`]). Both values are rooted until the
    /// call returns.
    fn import_module(
        &self,
        cx: &mut NativeCx<'_>,
        referrer: &str,
        specifier: Value,
        attributes: Vec<(String, String)>,
        promise: ObjectId,
    );
}

/// What stands in for a file in a `stack` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownFile {
    pub name: String,
    /// Whether the line and column follow it.
    pub position: bool,
}

/// A promise rejected without a handler, or handled after that.
#[derive(Clone, Debug)]
pub struct Rejection {
    pub event: RejectionEvent,
    pub promise: Value,
    /// The realm of the code that did it.
    pub realm: crate::RealmId,
    /// The files of the script frames that ran, innermost first, one name for
    /// neighbours of the same file; `None` for code without one.
    pub files: Vec<Option<String>>,
}

/// A pending job, for [`NativeCx::run_job`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct JobId(u64);

/// What an object is, as far as its kind says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectClass {
    Ordinary,
    /// One with an embedder's datum.
    Host,
    Array,
    /// A function written in JavaScript.
    Function,
    NativeFunction,
    BoundFunction,
    Proxy,
    Promise,
    ArrayBuffer,
    SharedArrayBuffer,
    DataView,
    TypedArray(ElementKind),
    Map,
    Set,
    WeakMap,
    WeakSet,
    Date,
    RegExp,
    Error,
    Other,
}

/// A saved state of the legacy `RegExp` properties.
#[derive(Clone, Copy, Debug)]
pub struct LegacyMatch([Value; 5]);

/// A running script frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSite {
    /// The file name its code was compiled with.
    pub file: Option<String>,
    /// The one-based line and column it is at.
    pub position: Option<(u32, u32)>,
}

impl Runtime {
    /// Lets `embedder` take its part.
    pub fn set_embedder(&mut self, embedder: Rc<dyn Embedder>) {
        self.host().embedder = Some(embedder);
    }
}

impl Heap {
    pub fn object_class(&self, object: ObjectId) -> ObjectClass {
        match self.object_kind(object) {
            ObjectKind::Ordinary if self.header(object).has(flags::ERROR) => ObjectClass::Error,
            ObjectKind::Ordinary => ObjectClass::Ordinary,
            ObjectKind::Array => ObjectClass::Array,
            ObjectKind::Function if self.function_bytecode(object).is_some() => {
                ObjectClass::Function
            }
            ObjectKind::Function => ObjectClass::NativeFunction,
            ObjectKind::BoundFunction => ObjectClass::BoundFunction,
            ObjectKind::Proxy => ObjectClass::Proxy,
            ObjectKind::Date => ObjectClass::Date,
            ObjectKind::RegExp => ObjectClass::RegExp,
            _ => match self.internal_tag(object) {
                InternalTag::HostData => ObjectClass::Host,
                InternalTag::Promise => ObjectClass::Promise,
                InternalTag::ArrayBuffer => ObjectClass::ArrayBuffer,
                InternalTag::SharedArrayBuffer => ObjectClass::SharedArrayBuffer,
                InternalTag::DataView => ObjectClass::DataView,
                InternalTag::TypedArray => {
                    ObjectClass::TypedArray(super::typed::view(self, object).0.kind)
                }
                InternalTag::Map => ObjectClass::Map,
                InternalTag::Set => ObjectClass::Set,
                InternalTag::WeakMap => ObjectClass::WeakMap,
                InternalTag::WeakSet => ObjectClass::WeakSet,
                _ => ObjectClass::Other,
            },
        }
    }

    /// The datum of a host object, whatever its type; `None` for any other
    /// object.
    pub fn host_data(&self, object: ObjectId) -> Option<Rc<dyn Any>> {
        if self.internal_tag(object) != InternalTag::HostData {
            return None;
        }
        match &self.internal(object).data {
            InternalData::HostData(data) => Some(Rc::clone(data)),
            InternalData::Traced(datum) => Some(Rc::clone(&datum.data)),
            _ => None,
        }
    }

    /// `IsCallable(value)`.
    pub fn is_callable(&self, value: Value) -> bool {
        super::ops::is_callable(self, value)
    }

    /// `IsConstructor(value)`.
    pub fn is_constructor(&self, value: Value) -> bool {
        value
            .as_object()
            .is_some_and(|object| self.header(object).has(flags::CONSTRUCTOR))
    }

    /// Whether the embedder has not heard of every job and rejection
    /// ([`NativeCx::announce`]).
    #[inline]
    pub fn has_news(&self) -> bool {
        self.jobs.unannounced != self.jobs.next() || !self.rejection_events.is_empty()
    }
}

impl NativeCx<'_> {
    /// Every job made and every rejection tracked since the last call. The
    /// promises are unrooted.
    pub fn announce(&mut self) -> (Vec<JobId>, Vec<Rejection>) {
        let jobs = &mut self.heap.jobs;
        let made = (jobs.unannounced..jobs.next()).map(JobId).collect();
        jobs.unannounced = jobs.next();
        (made, core::mem::take(&mut self.heap.rejection_events))
    }

    /// Runs one job, unless it has run; the throw of one that throws.
    pub fn run_job(&mut self, job: JobId) -> Result<(), Throw> {
        super::jobs::run_numbered(&mut self.cx(), job.0)
    }

    /// `ClearKeptObjects`, for an embedder with jobs of its own.
    pub fn clear_kept_objects(&mut self) {
        self.heap.kept.clear();
    }

    /// Stops the running script: the throw no `catch` sees, until
    /// [`Self::clear_interrupted`].
    #[cold]
    pub fn interrupt(&mut self) -> Throw {
        self.heap.vm.interrupted = true;
        self.heap.vm.poll = 1;
        error::throw(&mut self.cx(), crate::ErrorKind::Internal, "interrupted")
    }

    /// `PerformPromiseThen` with a new promise, which it returns unrooted.
    /// The caller keeps the values alive.
    pub fn promise_then(
        &mut self,
        promise: ObjectId,
        on_fulfilled: Value,
        on_rejected: Value,
    ) -> Result<ObjectId, Throw> {
        let mut cx = self.cx();
        let mark = cx.heap.roots().mark();
        let constructor = cx.realm.intrinsic(crate::Intrinsic::Promise);
        let result = super::jobs::new_capability(&mut cx, Value::object(constructor)).and_then(
            |capability| {
                super::jobs::perform_then(
                    &mut cx,
                    promise,
                    on_fulfilled,
                    on_rejected,
                    Some(capability),
                    Value::UNDEFINED,
                )?;
                Ok(capability[0].as_object().expect("a promise"))
            },
        );
        cx.heap.roots().truncate(mark);
        result
    }

    /// `Symbol.<name>`'s name, for a well-known symbol.
    pub fn well_known_symbol_name(&self, symbol: Value) -> Option<&'static str> {
        let symbol = symbol.as_symbol()?;
        self.realm
            .symbols
            .all()
            .into_iter()
            .find(|&(_, id)| id == symbol)
            .map(|(name, _)| name)
    }

    /// What `RegExp.lastMatch` and the other legacy properties describe, to
    /// put back with [`Self::restore_legacy_match`]. The values are kept alive
    /// until the caller's roots are truncated.
    pub fn save_legacy_match(&mut self) -> LegacyMatch {
        let cx = self.cx();
        let record = cx.realm.intrinsic(crate::Intrinsic::RegExpLegacy);
        let slots = core::array::from_fn(|slot| cx.heap.internal_slot(record, slot));
        for value in slots {
            cx.heap.roots().push(value);
        }
        LegacyMatch(slots)
    }

    /// Makes the legacy `RegExp` properties describe `saved` again.
    pub fn restore_legacy_match(&mut self, saved: LegacyMatch) {
        let cx = self.cx();
        let record = cx.realm.intrinsic(crate::Intrinsic::RegExpLegacy);
        for (slot, value) in saved.0.into_iter().enumerate() {
            cx.heap.set_internal_slot(record, slot, value);
        }
    }

    /// How many script frames run.
    pub fn frame_count(&self) -> usize {
        self.heap.vm.frames.len()
    }

    /// Script frame `index`, 0 the innermost.
    pub fn frame_site(&mut self, index: usize) -> Option<FrameSite> {
        let cx = self.cx();
        let vm = &cx.heap.vm;
        let at = vm.frames.len().checked_sub(index + 1)?;
        let frame = &vm.frames[at];
        let unit = cx.unit(frame.unit);
        // Where the frame called native code, else where it called the next
        // frame.
        let pc = vm
            .natives
            .iter()
            .find(|site| site.depth as usize == at + 1)
            .and_then(|site| site.instruction(&unit))
            .or_else(|| {
                let above = vm.frames.get(at + 1)?;
                super::interp::resume_pc(&unit, above.return_pc).map(|pc| pc - 1)
            });
        Some(FrameSite {
            file: unit.filename().map(|file| file.to_string()),
            position: pc.and_then(|pc| unit.position(pc)),
        })
    }

    /// The file name `function`'s code was compiled with; `None` for a
    /// function that is not JavaScript.
    pub fn function_file(&mut self, function: ObjectId) -> Option<String> {
        let cx = self.cx();
        if cx.heap.object_kind(function) != ObjectKind::Function {
            return None;
        }
        let bytecode = cx.heap.function_bytecode(function)?;
        let unit = cx.unit(cx.heap.bytecode_unit(bytecode));
        unit.filename().map(|file| file.to_string())
    }

    /// The source text of the first function inside `function`'s code, a
    /// script's function too.
    pub fn inner_function_source(&mut self, function: ObjectId) -> Option<Vec<u16>> {
        super::compile::inner_source(&self.cx(), function)
    }

    /// `[[BoundTargetFunction]]`.
    pub fn bound_target(&self, function: ObjectId) -> Option<ObjectId> {
        (self.heap.object_kind(function) == ObjectKind::BoundFunction)
            .then(|| self.heap.internal_slot(function, 0).as_object())
            .flatten()
    }

    /// The first `limit` indices of `object`'s elements. Index keys it keeps
    /// with its named properties are not among them.
    pub fn element_indices(&self, object: ObjectId, limit: usize) -> Vec<u32> {
        self.heap.element_indices(object, limit)
    }

    /// What a test host reports of a thrown object without running
    /// JavaScript: the error name (an own `name` string, else the
    /// prototype's, else the prototype's `constructor`'s own `name` other
    /// than `Object`), the own `message` string, and the own `stack` string,
    /// else an error object's backtrace.
    /// Accessors and non-string values count as absent; `None` for a
    /// primitive.
    pub fn thrown_summary(&mut self, value: Value) -> Option<ThrownSummary> {
        let object = value.as_object()?;
        let heap = &mut *self.heap;
        let (Ok(name), Ok(message), Ok(constructor)) = (
            heap.intern("name"),
            heap.intern("message"),
            heap.intern("constructor"),
        ) else {
            return Some(ThrownSummary::default());
        };
        let cx = self.cx();
        let heap = &*cx.heap;
        let names = &cx.realm.names;
        let units = cx.units();
        let own = |object: ObjectId, key: StringId| {
            let key = Names::key(key);
            if let Some(found) = heap.lookup_own(object, key)
                && found.1.has(crate::shape::PropertyFlags::AUTOINIT)
            {
                let value = crate::vm::property::peek_data(heap, units, names, object, key, found);
                return Some(crate::vm::property::Found::Data(value));
            }
            crate::vm::property::own(heap, names, object, key)
        };
        let own_string = |object: ObjectId, key: StringId| match own(object, key) {
            Some(crate::vm::property::Found::Data(value)) => {
                Some(value.as_string().map(|id| heap.string_text(id)))
            }
            Some(_) => Some(None),
            None => None,
        };
        // `Some(Some(name))` names it, `Some(None)` stops the walk.
        let named = |found: Option<Option<String>>| match found {
            Some(Some(name)) if !name.is_empty() => Some(Some(name)),
            Some(_) => Some(None),
            None => None,
        };
        let error_name = named(own_string(object, name))
            .or_else(|| {
                let prototype = heap.prototype_of(object)?;
                named(own_string(prototype, name)).or_else(|| {
                    let Some(crate::vm::property::Found::Data(function)) =
                        own(prototype, constructor)
                    else {
                        return Some(None);
                    };
                    let function = function.as_object()?;
                    Some(
                        own_string(function, name)
                            .flatten()
                            .filter(|name| !name.is_empty() && name != "Object"),
                    )
                })
            })
            .flatten();
        Some(ThrownSummary {
            name: error_name,
            message: own_string(object, message).flatten(),
            // Without the header line, which `name` and `message` give.
            stack: own_string(object, names.stack)
                .map(|stack| {
                    let mut units: Vec<u16> = stack?.encode_utf16().collect();
                    if let Some(header) = error::captured_header(heap, cx.realm, object) {
                        error::strip_header(&mut units, heap.string(header).repr().units());
                    }
                    Some(String::from_utf16_lossy(&units))
                })
                .unwrap_or_else(|| {
                    error::captured_stack(heap, cx.realm, object).map(|id| heap.string_text(id))
                }),
        })
    }
}
