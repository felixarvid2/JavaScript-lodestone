//! Code compiled at run time: `eval`, the `Function` constructors,
//! `$262.evalScript` and `Function.prototype.toString`'s source text, through
//! the compile host the embedder installs.
//!
//! The core has no front end. The embedder installs a [`CompileFn`] that
//! compiles and lowers source into a [`Compiler`], the part of the runtime a
//! lowering needs (the heap, the code store, the realm), which the natives
//! can lend while the loop holds the code store: units compiled at run time
//! are published into the heap, which frees them once unreachable.
//!
//! A compilation keeps what it makes alive until it ends: a unit published
//! but not yet instantiated is pinned, and the atoms it interns (keys, names,
//! string constants) are held. Before the program runs, its atoms are pinned
//! for good instead.

use alloc::{boxed::Box, format, string::String, vec::Vec};

use super::native::CallSite;
use super::{Cx, Throw, error, ops};
use crate::ErrorKind;
use crate::bytecode::{CodeStore, CodeUnit, CodeUnitId, Units, ValidateError, validate};
use crate::heap::compiled::Compiled;
use crate::heap::hash::FxHashMap;
use crate::heap::{AtomMode, BytecodeTemplate, Heap, HeapError};
use crate::runtime::{Intrinsic, Realm};
use crate::value::{BytecodeId, ObjectId, Value};

/// The code store and where a compilation publishes.
enum Store<'a> {
    /// Into the store, which no loop borrows.
    Owned(&'a mut CodeStore),
    /// Into the store, which the running loop borrows.
    Late(&'a CodeStore),
    /// Into the heap, which frees the units nothing reaches.
    Shared(&'a CodeStore),
}

/// The runtime's parts a compilation uses. Dropping it ends the
/// compilation: its pinned units and held atoms are released (a
/// [`Compiler::reborrow`] ends nothing).
pub struct Compiler<'a> {
    heap: &'a mut Heap,
    code: Store<'a>,
    realm: &'a Realm,
    /// The atom mode before the compilation, restored after it.
    mode: AtomMode,
    /// Where the compilation's pinned units and held atoms start.
    pins: usize,
    held: usize,
    /// Whether dropping it ends the compilation (not a reborrow's).
    ends: bool,
}

impl Drop for Compiler<'_> {
    fn drop(&mut self) {
        if !self.ends {
            return;
        }
        self.heap.set_atom_mode(self.mode);
        self.heap.code.unpin(self.pins);
        self.heap.release_held_atoms(self.held);
    }
}

impl<'a> Compiler<'a> {
    fn with(heap: &'a mut Heap, code: Store<'a>, realm: &'a Realm, mode: AtomMode) -> Self {
        let pins = heap.code.pin_mark();
        let held = heap.held_atoms_mark();
        let mode = heap.set_atom_mode(mode);
        Compiler {
            heap,
            code,
            realm,
            mode,
            pins,
            held,
            ends: true,
        }
    }

    pub(crate) fn new(heap: &'a mut Heap, code: &'a CodeStore, realm: &'a Realm) -> Self {
        Compiler::with(heap, Store::Shared(code), realm, AtomMode::Hold)
    }

    pub(crate) fn owned(heap: &'a mut Heap, code: &'a mut CodeStore, realm: &'a Realm) -> Self {
        Compiler::with(heap, Store::Owned(code), realm, AtomMode::Pin)
    }

    /// [`Compiler::owned`] while the loop runs: the units live as long as
    /// the runtime, their constants as long as something reaches them.
    pub(crate) fn late(heap: &'a mut Heap, code: &'a CodeStore, realm: &'a Realm) -> Self {
        Compiler::with(heap, Store::Late(code), realm, AtomMode::Hold)
    }

    /// The same parts for a shorter borrow (a host callback's view).
    pub fn reborrow(&mut self) -> Compiler<'_> {
        let code = match &mut self.code {
            Store::Owned(code) => Store::Owned(code),
            Store::Late(code) => Store::Late(code),
            Store::Shared(code) => Store::Shared(code),
        };
        Compiler {
            heap: self.heap,
            code,
            realm: self.realm,
            mode: self.mode,
            pins: self.pins,
            held: self.held,
            ends: false,
        }
    }

    /// [`NativeCx::new_host_function`](crate::NativeCx::new_host_function).
    pub fn new_host_function(
        &mut self,
        name: &str,
        length: u32,
        constructor: bool,
        data: &[Value],
        body: alloc::rc::Rc<super::native::HostFn>,
    ) -> Result<ObjectId, HeapError> {
        crate::embed::host_function(self.heap, self.realm, name, length, constructor, data, body)
    }

    /// [`NativeCx::new_host_object`](crate::NativeCx::new_host_object).
    pub fn new_host_object(
        &mut self,
        prototype: Option<ObjectId>,
        data: alloc::rc::Rc<dyn core::any::Any>,
    ) -> Result<ObjectId, HeapError> {
        crate::embed::host_object(self.heap, prototype, data)
    }

    /// Holds `value` as long as the result lives.
    pub fn root(&self, value: Value) -> crate::Rooted {
        self.heap.handles().root(value)
    }

    /// A new error object of `kind` with `message` and an empty `stack`: an
    /// error a host callback raises, with no JavaScript frame, as QuickJS's.
    pub fn new_error(&mut self, kind: ErrorKind, message: &str) -> Result<Value, HeapError> {
        let empty = Value::string(self.realm.names.empty);
        self.new_error_with_stack(kind, message, empty)
    }

    /// An error object of `kind` with `message`, whose backtrace is `stack`,
    /// which needs no rooting.
    fn new_error_with_stack(
        &mut self,
        kind: ErrorKind,
        message: &str,
        stack: Value,
    ) -> Result<Value, HeapError> {
        let prototype = self.realm.intrinsic(kind.prototype());
        let mark = self.heap.roots().mark();
        self.heap.roots().push(stack);
        let message_text = message;
        let message = self.heap.alloc_string(message)?;
        self.heap.roots().push(Value::string(message));
        let result = (|| {
            let object = self
                .heap
                .alloc_object(crate::ObjectKind::Ordinary, Some(prototype), 1)?;
            self.heap
                .set_object_flag(object, crate::heap::object::flags::ERROR);
            self.heap.roots().push(Value::object(object));
            let key = crate::runtime::Names::key(self.realm.names.message);
            self.heap.add_property(
                object,
                key,
                crate::PropertyFlags::data(true, false, true),
                Value::string(message),
            )?;
            let key = crate::heap::atom::PropertyKey::symbol(self.realm.error_stack);
            self.heap.add_property(
                object,
                key,
                crate::PropertyFlags::data(true, false, true),
                stack,
            )?;
            let name = kind.name();
            let separator = if message_text.is_empty() { "" } else { ": " };
            let header: alloc::vec::Vec<u16> = [name, separator, message_text]
                .iter()
                .flat_map(|part| part.encode_utf16())
                .collect();
            let header = self.heap.alloc_string_units(&header)?;
            let key = crate::heap::atom::PropertyKey::symbol(self.realm.error_header);
            self.heap.add_property(
                object,
                key,
                crate::PropertyFlags::data(true, false, true),
                Value::string(header),
            )?;
            Ok(Value::object(object))
        })();
        self.heap.roots().truncate(mark);
        result
    }

    /// [`Compiler::new_error`] located at `file:line:column` (a module's
    /// compile error): `fileName`, `lineNumber`, `columnNumber`, and a
    /// `stack` of the location alone.
    pub fn new_located_error(
        &mut self,
        kind: ErrorKind,
        message: &str,
        file: &str,
        line: u32,
        column: u32,
    ) -> Result<Value, HeapError> {
        let stack = self
            .heap
            .alloc_string(&format!("    at {file}:{line}:{column}\n"))?;
        let error = self.new_error_with_stack(kind, message, Value::string(stack))?;
        let object = error.as_object().expect("an error object");
        let names = self.realm.names;
        let mark = self.heap.roots().mark();
        self.heap.roots().push(error);
        let result = (|| {
            let flags = crate::PropertyFlags::data(true, false, true);
            let file_text = self.heap.alloc_string(file)?;
            self.heap.add_property(
                object,
                crate::runtime::Names::key(names.file_name),
                flags,
                Value::string(file_text),
            )?;
            self.heap.add_property(
                object,
                crate::runtime::Names::key(names.line_number),
                flags,
                Value::int32(line as i32),
            )?;
            self.heap.add_property(
                object,
                crate::runtime::Names::key(names.column_number),
                flags,
                Value::int32(column as i32),
            )?;
            Ok(error)
        })();
        self.heap.roots().truncate(mark);
        result
    }

    pub fn heap(&self) -> &Heap {
        self.heap
    }

    pub fn heap_mut(&mut self) -> &mut Heap {
        self.heap
    }

    /// Every published unit, static and dynamic.
    pub fn units(&self) -> Units<'_> {
        let code = match &self.code {
            Store::Owned(code) => &**code,
            Store::Late(code) | Store::Shared(code) => *code,
        };
        Units {
            code,
            dynamic: &self.heap.code,
        }
    }

    pub fn intrinsic(&self, intrinsic: Intrinsic) -> ObjectId {
        self.realm.intrinsic(intrinsic)
    }

    /// Validates `unit`, reserves its cache entries and publishes it: into
    /// the code store (its key atoms pinned), or into the heap (pinned until
    /// the compilation ends, its bytes charged to the collection trigger).
    /// Its children must be published first. A cap check may collect before
    /// the unit is installed.
    pub fn publish(&mut self, mut unit: CodeUnit) -> Result<CodeUnitId, ValidateError> {
        validate::validate(&unit, &|id| self.units().lookup(id))?;
        let dynamic = matches!(self.code, Store::Shared(_));
        if dynamic {
            // A transient clone needs a private, resolved copy. Measure
            // and trace that copy without retaining the image's atom table.
            #[cfg(feature = "static-code")]
            unit.code.make_owned();
            let atoms = unit.key_atoms();
            if !atoms.is_empty() || unit.metadata().is_some() {
                unit.metadata_mut().atoms = atoms;
            }
        }
        self.heap
            .admit_code(&mut unit, dynamic)
            .map_err(|_| ValidateError {
                at: None,
                kind: validate::ValidateErrorKind::OutOfMemory,
            })?;
        if !dynamic {
            // A static unit lives as long as the runtime, and so do its keys,
            // wherever they were interned. Pinning is idempotent, so a key
            // used twice needs no dedup.
            for atom in unit.key_atom_uses() {
                self.heap.pin_atom(atom);
            }
        }
        match &mut self.code {
            Store::Owned(code) => Ok(code.push(unit)),
            Store::Late(code) => Ok(code.push_late(unit)),
            Store::Shared(_) => {
                self.heap.gc.allocated = self.heap.gc.allocated.saturating_add(unit.bytes());
                Ok(self.heap.code.publish(unit, &mut self.heap.gc.room))
            }
        }
    }

    /// A function object for the published unit `root`, with a bytecode
    /// record for it and every unit below it. `constants` holds one table per
    /// unit, in the pre-order of [`Units::tree`].
    pub fn instantiate(
        &mut self,
        root: CodeUnitId,
        constants: &[&[Value]],
    ) -> Result<ObjectId, HeapError> {
        let code = match &self.code {
            Store::Owned(code) => &**code,
            Store::Late(code) | Store::Shared(code) => *code,
        };
        let code = Units {
            code,
            dynamic: &self.heap.code,
        };
        let order = code.tree(root);
        assert_eq!(order.len(), constants.len(), "one constant table per unit");
        let position: FxHashMap<CodeUnitId, u32> = order
            .iter()
            .enumerate()
            .map(|(index, &unit)| (unit, index as u32))
            .collect();
        let children: Vec<Vec<u32>> = order
            .iter()
            .map(|&id| {
                let unit = code.get(id);
                unit.children.iter().map(|child| position[child]).collect()
            })
            .collect();
        let tree: Vec<BytecodeTemplate<'_>> = order
            .iter()
            .zip(constants)
            .zip(&children)
            .map(|((&unit, &constants), children)| {
                assert_eq!(
                    constants.len(),
                    code.get(unit).constant_count as usize,
                    "constant table length"
                );
                BytecodeTemplate {
                    unit,
                    constants,
                    children,
                }
            })
            .collect();
        let prototype = self.realm.intrinsic(Intrinsic::FunctionPrototype);
        self.heap
            .alloc_bytecode_function(Some(prototype), None, &tree)
    }
}

impl Compiler<'_> {
    /// A tagged template's frozen site object.
    pub fn template_object(
        &mut self,
        cooked: &[Value],
        raw: &[Value],
    ) -> Result<ObjectId, HeapError> {
        use crate::heap::object::flags;
        let prototype = self.intrinsic(Intrinsic::ArrayPrototype);
        let names = self.realm.names;
        let heap = &mut *self.heap;
        let mark = heap.roots().mark();
        // An atom interned outside a compilation is weak.
        for &value in cooked.iter().chain(raw) {
            heap.roots().push(value);
        }
        let result = (|| {
            let raw_array = heap.alloc_array(Some(prototype), raw.len() as u32)?;
            heap.roots().push(Value::object(raw_array));
            let array = heap.alloc_array(Some(prototype), cooked.len() as u32)?;
            heap.roots().push(Value::object(array));
            for (target, values) in [(raw_array, raw), (array, cooked)] {
                for (index, &value) in values.iter().enumerate() {
                    let key =
                        crate::PropertyKey::index(index as u32).ok_or(HeapError::OutOfMemory)?;
                    heap.add_property(
                        target,
                        key,
                        crate::PropertyFlags::data(false, true, false),
                        value,
                    )?;
                }
                heap.set_array_length(target, values.len() as u32);
            }
            let raw_key = crate::runtime::Names::key(names.raw);
            heap.add_property(
                array,
                raw_key,
                crate::PropertyFlags::data(false, false, false),
                Value::object(raw_array),
            )?;
            for target in [raw_array, array] {
                heap.set_object_flag(target, flags::SPARSE | flags::LENGTH_READONLY);
                heap.clear_object_flag(target, flags::EXTENSIBLE);
            }
            Ok(array)
        })();
        heap.roots().truncate(mark);
        result
    }
}

/// What to compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompileKind<'s> {
    /// A script (`$262.evalScript`): its declarations are global.
    Script,
    /// Indirect eval code: the root returns the completion value.
    IndirectEval,
    /// A `Function` constructor's source, a function expression in
    /// parentheses: as indirect eval code, but the function's name is not a
    /// binding of its own.
    Function,
    /// Direct eval code, with the calling scope's
    /// [`descriptor`](crate::bytecode::EvalEnvironment): the root's first
    /// captures are that environment's.
    DirectEval(&'s [u8]),
    /// The function `code` describes, whose captures, name and length are
    /// those of its stub: the result is a function over its unit. The
    /// request has no source.
    Lazy {
        code: &'s crate::bytecode::LazyCode,
        stub: &'s CodeUnit,
    },
}

/// A compilation request.
#[derive(Clone, Copy, Debug)]
pub struct CompileRequest<'s> {
    pub source: &'s [u16],
    pub kind: CompileKind<'s>,
    pub filename: &'s str,
}

/// A failed compilation: the error to throw.
#[derive(Clone, Debug)]
pub struct CompileError {
    pub kind: ErrorKind,
    pub message: String,
    /// A value the embedder threw instead (a module loader's own error
    /// object): thrown as is, `kind` and `message` unused. It must stay
    /// rooted until the core throws it (a handle the embedder releases
    /// after the entry).
    pub thrown: Option<Value>,
    /// Where in which source the error is (a syntax error's file, line and
    /// column, one-based): the error's `stack` starts with it, as
    /// QuickJS's does.
    pub location: Option<(Box<str>, u32, u32)>,
}

impl CompileError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        CompileError {
            kind,
            message: message.into(),
            thrown: None,
            location: None,
        }
    }

    /// The error located at `line` and `column` of `file`.
    pub fn at(mut self, file: &str, line: u32, column: u32) -> Self {
        self.location = Some((file.into(), line, column));
        self
    }

    pub fn thrown(value: Value) -> Self {
        CompileError {
            kind: ErrorKind::Internal,
            message: String::new(),
            thrown: Some(value),
            location: None,
        }
    }
}

/// Throws a compile failure.
pub(crate) fn throw_failure(cx: &mut Cx<'_>, failure: CompileError) -> Throw {
    match (failure.thrown, failure.location) {
        (Some(value), _) => Throw(value),
        (None, Some((file, line, column))) => {
            error::throw_located(cx, failure.kind, &failure.message, &file, line, column)
        }
        (None, None) => error::throw(cx, failure.kind, &failure.message),
    }
}

/// The embedder's compiler: the root function of the compiled code, to be
/// called with the global object as `this`.
pub type CompileFn = fn(&mut Compiler<'_>, &CompileRequest<'_>) -> Result<ObjectId, CompileError>;

/// Compiles `source` through the host, throwing its error.
pub(crate) fn compile(
    cx: &mut Cx<'_>,
    source: &[u16],
    kind: CompileKind<'_>,
) -> Result<ObjectId, Throw> {
    compile_named(cx, source, kind, "<input>")
}

/// What compiling may take per unit of source.
const SOURCE_BYTES: usize = 32;

/// [`compile`] with the filename the code's positions name.
pub(crate) fn compile_named(
    cx: &mut Cx<'_>,
    source: &[u16],
    kind: CompileKind<'_>,
    filename: &str,
) -> Result<ObjectId, Throw> {
    let Some(compile) = cx.host.compile else {
        return Err(super::object::unsupported(cx, "eval"));
    };
    let key = match kind {
        CompileKind::IndirectEval => Some(&[0][..]),
        CompileKind::Function => Some(&[1][..]),
        // A descriptor is never one byte.
        CompileKind::DirectEval(descriptor) => Some(descriptor),
        _ => None,
    };
    let key = key.filter(|_| filename == "<input>" && Compiled::keeps(source));
    let realm = cx.heap.realm;
    if let Some(key) = key
        && let Some(kept) = cx.heap.compiled.get(realm, key, source)
    {
        cx.heap.vm.work(source.len());
        return super::interp::closure_again(cx, kept);
    }
    // The front end's trees are not charged while they are built: a source
    // the cap could not hold is refused before it starts.
    let bytes = source.len().saturating_mul(SOURCE_BYTES);
    error::scratch(cx, bytes, &[])?;
    cx.heap.vm.work(bytes);
    let request = CompileRequest {
        source,
        kind,
        filename,
    };
    let result = compile(
        &mut Compiler::new(cx.heap, cx.static_code, cx.realm),
        &request,
    );
    match (result, key) {
        (Ok(function), Some(key)) => {
            // Kept as compiled; the caller gets a closure of its own.
            cx.heap.compiled.insert(realm, key, source, function);
            super::interp::closure_again(cx, function)
        }
        (Ok(function), None) => Ok(function),
        (Err(failure), _) => Err(throw_failure(cx, failure)),
    }
}

/// Compiles the function `bytecode` is the stub of, and puts its code in the
/// record's place: every closure over the record then runs it. The code goes
/// where the stub is.
pub(crate) fn compile_stub(
    cx: &mut Cx<'_>,
    bytecode: BytecodeId,
    stub: &CodeUnit,
    dynamic: bool,
) -> Result<(), Throw> {
    let compile = cx.host.compile.expect("the compiler that made the stub");
    let code = stub.metadata().and_then(|metadata| metadata.lazy.as_ref());
    let code = code.expect("a stub's function");
    let bytes = stub.source().map_or(0, <[u8]>::len) * SOURCE_BYTES;
    error::scratch(cx, bytes, &[])?;
    cx.heap.vm.work(bytes);
    let request = CompileRequest {
        source: &[],
        kind: CompileKind::Lazy { code, stub },
        filename: "",
    };
    let mut compiler = if dynamic {
        Compiler::new(cx.heap, cx.static_code, cx.realm)
    } else {
        Compiler::late(cx.heap, cx.static_code, cx.realm)
    };
    let result = compile(&mut compiler, &request);
    drop(compiler);
    match result {
        Ok(function) => {
            let compiled = cx.heap.function_bytecode(function);
            cx.heap
                .swap_bytecode(bytecode, compiled.expect("a bytecode function"));
            Ok(())
        }
        Err(failure) => Err(throw_failure(cx, failure)),
    }
}

/// Compiles and runs `source` on the global object.
fn run(cx: &mut Cx<'_>, source: &[u16], kind: CompileKind<'_>) -> Result<Value, Throw> {
    let function = compile(cx, source, kind)?;
    run_function(cx, function)
}

fn run_function(cx: &mut Cx<'_>, function: ObjectId) -> Result<Value, Throw> {
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(function));
    let global = Value::object(cx.realm.global_this());
    let result = super::call(cx, Value::object(function), global, &[]);
    cx.heap.roots().truncate(mark);
    result
}

/// `HostEnsureCanCompileStrings`. The caller keeps the strings alive.
#[inline]
pub(crate) fn may_compile(
    cx: &mut Cx<'_>,
    parameters: &[Value],
    body: Value,
    direct: bool,
) -> Result<(), Throw> {
    let Some(embedder) = &cx.host.embedder else {
        return Ok(());
    };
    let embedder = alloc::rc::Rc::clone(embedder);
    embedder.may_compile_strings(&mut crate::NativeCx::from_cx(cx), parameters, body, direct)
}

/// The string `eval(argument)` runs: a string, or what the host gives for an
/// object (`HostGetCodeForEval`). `None`: `eval` returns its argument. The
/// caller roots the result.
pub(super) fn code_for_eval(cx: &mut Cx<'_>, argument: Value) -> Result<Option<Value>, Throw> {
    if argument.as_string().is_some() {
        return Ok(Some(argument));
    }
    if argument.as_object().is_none() {
        return Ok(None);
    }
    let Some(embedder) = &cx.host.embedder else {
        return Ok(None);
    };
    let embedder = alloc::rc::Rc::clone(embedder);
    let code = embedder.code_for_eval(&mut crate::NativeCx::from_cx(cx), argument)?;
    Ok(code.filter(|code| code.as_string().is_some()))
}

/// `%eval%(x)` called as a function: indirect eval. A call written as a
/// direct `eval` runs in [`environment`](super::environment) instead.
pub(crate) fn eval(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let argument = site.arg(cx, 0);
    let source = code_for_eval(cx, argument)?;
    let Some((source, string)) = source.and_then(|s| Some((s, s.as_string()?))) else {
        return Ok(argument);
    };
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(source);
    let units = may_compile(cx, &[], source, false).and_then(|()| ops::try_units(cx, string));
    cx.heap.roots().truncate(mark);
    run(cx, &units?, CompileKind::IndirectEval)
}

/// Which `Function` constructor runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FunctionKind {
    Normal,
    Generator,
    Async,
    AsyncGenerator,
}

/// Compiles `source`, a function expression in parentheses put together from
/// strings: a string that ends the expression early is an error.
fn compile_whole_function(cx: &mut Cx<'_>, source: &[u16]) -> Result<ObjectId, Throw> {
    let function = compile(cx, source, CompileKind::Function)?;
    let whole = inner_source(cx, function)
        .is_none_or(|inner| inner.as_slice() == &source[1..source.len() - 1]);
    if whole {
        Ok(function)
    } else {
        Err(error::throw(
            cx,
            ErrorKind::Syntax,
            "invalid parameters or body",
        ))
    }
}

/// The source text of the first function inside `function`, if it was
/// recorded.
pub(crate) fn inner_source(cx: &Cx<'_>, function: ObjectId) -> Option<Vec<u16>> {
    let bytecode = cx.heap.function_bytecode(function)?;
    let unit = cx.unit(cx.heap.bytecode_unit(bytecode));
    let inner = cx.unit(*unit.children.first()?);
    Some(wtf8_units(inner.source()?))
}

/// Whether parameters are only names and commas, which cannot end the
/// parameter list.
fn plain_parameters(units: &[u16]) -> bool {
    units.iter().all(|&unit| {
        u8::try_from(unit).is_ok_and(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b' ' | b',' | b'\n')
        })
    })
}

/// `CreateDynamicFunction`: the parameters and body in
/// `(function anonymous(…\n) {\n…\n})`, evaluated as indirect eval code.
/// Each must be complete on its own.
pub(crate) fn function_constructor(
    cx: &mut Cx<'_>,
    site: CallSite,
    kind: FunctionKind,
) -> Result<Value, Throw> {
    let mark = cx.heap.roots().mark();
    let mut strings = Vec::with_capacity(site.argc.max(1));
    for index in 0..site.argc {
        let string = site.arg(cx, index);
        let string = ops::to_string(cx, string)?;
        cx.heap.roots().push(string);
        strings.push(string);
    }
    let body = strings.pop().unwrap_or(Value::string(cx.realm.names.empty));
    may_compile(cx, &strings, body, false)?;
    let mut source: Vec<u16> = Vec::new();
    let text = |source: &mut Vec<u16>, text: &str| source.extend(text.encode_utf16());
    text(&mut source, "(");
    if matches!(kind, FunctionKind::Async | FunctionKind::AsyncGenerator) {
        text(&mut source, "async ");
    }
    text(&mut source, "function");
    if matches!(kind, FunctionKind::Generator | FunctionKind::AsyncGenerator) {
        text(&mut source, "*");
    }
    text(&mut source, " anonymous(");
    let head = source.len();
    for (index, parameter) in strings.iter().enumerate() {
        if index > 0 {
            text(&mut source, ",");
        }
        source.extend(ops::units(cx.heap, parameter.as_string().unwrap()));
    }
    if !plain_parameters(&source[head..]) {
        let mut parameters = source.clone();
        text(&mut parameters, "\n) {\n})");
        compile_whole_function(cx, &parameters)?;
    }
    text(&mut source, "\n) {\n");
    source.extend(ops::units(cx.heap, body.as_string().unwrap()));
    cx.heap.roots().truncate(mark);
    text(&mut source, "\n})");
    let function = compile_whole_function(cx, &source)?;
    let function = run_function(cx, function)?;
    let Some(object) = function.as_object() else {
        return Err(error::type_error(cx, "not an object"));
    };
    let default = match kind {
        FunctionKind::Normal => Intrinsic::FunctionPrototype,
        FunctionKind::Generator => Intrinsic::GeneratorFunctionPrototype,
        FunctionKind::Async => Intrinsic::AsyncFunctionPrototype,
        FunctionKind::AsyncGenerator => Intrinsic::AsyncGeneratorFunctionPrototype,
    };
    if site.construct && !site.new_target.is_undefined() {
        let mark = cx.heap.roots().mark();
        cx.heap.roots().push(function);
        let prototype = super::object::prototype_from_constructor(cx, site.new_target, default);
        cx.heap.roots().truncate(mark);
        let prototype = prototype?;
        if !super::object::set_prototype_of(cx, object, Value::object(prototype))? {
            return Err(error::type_error(cx, "prototype is immutable"));
        }
    }
    Ok(function)
}

/// The unit flags of a bytecode function (its kind), or `None` for any
/// other function.
pub(crate) fn function_kind_flags(cx: &Cx<'_>, function: ObjectId) -> Option<u16> {
    if cx.heap.object_kind(function) != crate::ObjectKind::Function {
        return None;
    }
    let bytecode = cx.heap.function_bytecode(function)?;
    let unit = cx.heap.bytecode_unit(bytecode);
    Some(cx.unit(unit).flags)
}

/// The source text of a bytecode function, if it was recorded.
pub(crate) fn function_source(cx: &Cx<'_>, function: ObjectId) -> Option<Vec<u16>> {
    if cx.heap.object_kind(function) != crate::ObjectKind::Function {
        return None;
    }
    let bytecode = cx.heap.function_bytecode(function)?;
    let unit = cx.heap.bytecode_unit(bytecode);
    let unit = cx.unit(unit);
    Some(wtf8_units(unit.source()?))
}

/// The UTF-16 units of source `bytes` as QuickJS's `JS_NewStringLen` reads
/// them (`Function.prototype.toString` of a function's debug source): a
/// surrogate's three-byte form gives the lone unit back, and an invalid
/// sequence gives one U+FFFD, skipping its continuation bytes, the next
/// byte and that byte's continuation bytes.
fn wtf8_units(bytes: &[u8]) -> Vec<u16> {
    if bytes.is_ascii() {
        return bytes.iter().map(|&byte| u16::from(byte)).collect();
    }
    let continuation = |byte: u8| (0x80..0xc0).contains(&byte);
    let mut units = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let lead = bytes[index];
        if lead < 0x80 {
            units.push(u16::from(lead));
            index += 1;
            continue;
        }
        // QuickJS's `unicode_from_utf8`.
        let (length, mask, minimum) = match lead {
            0xc0..=0xdf => (1, 0x1f, 0x80),
            0xe0..=0xef => (2, 0x0f, 0x800),
            0xf0..=0xf7 => (3, 0x07, 0x1_0000),
            0xf8..=0xfb => (4, 0x03, 0x20_0000),
            0xfc..=0xfd => (5, 0x01, 0x400_0000),
            _ => (0, 0, 0),
        };
        let decoded = (length > 0 && index + length < bytes.len())
            .then(|| &bytes[index + 1..=index + length])
            .filter(|tail| tail.iter().all(|&byte| continuation(byte)))
            .map(|tail| {
                tail.iter().fold(u32::from(lead & mask), |code, &byte| {
                    code << 6 | u32::from(byte & 0x3f)
                })
            })
            .filter(|&code| code >= minimum && code <= 0x10_ffff);
        match decoded {
            Some(code) if code >= 0x1_0000 => {
                let code = code - 0x1_0000;
                units.push(0xd800 | (code >> 10) as u16);
                units.push(0xdc00 | (code & 0x3ff) as u16);
                index += length + 1;
            }
            Some(code) => {
                units.push(code as u16);
                index += length + 1;
            }
            None => {
                units.push(0xfffd);
                while index < bytes.len() && continuation(bytes[index]) {
                    index += 1;
                }
                if index < bytes.len() {
                    index += 1;
                    while index < bytes.len() && continuation(bytes[index]) {
                        index += 1;
                    }
                }
            }
        }
    }
    units
}

/// `$262.evalScript(source)`: the source as a separate script. qjs's
/// `load(path)` (`qjs --std`): the file, run as a script.
pub(crate) fn load(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    load_script(cx, site).map(|_| Value::UNDEFINED)
}

/// qjs's `__loadScript(path)`: the file, run as a script; its completion
/// value.
pub(crate) fn load_script(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let path = site.arg(cx, 0);
    let path = ops::to_string(cx, path)?;
    let path = cx.heap.string_text(path.as_string().unwrap());
    let Some(text) = cx.host.hooks.read_file(&path) else {
        let message = format!("could not load '{path}'");
        return Err(error::throw(cx, ErrorKind::Reference, &message));
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let function = compile_named(cx, &units, CompileKind::Script, &path)?;
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(function));
    let global = Value::object(cx.realm.global_this());
    let result = super::call(cx, Value::object(function), global, &[]);
    cx.heap.roots().truncate(mark);
    result
}

/// qjs's `read(path)` (`qjs --std`): the file's text.
pub(crate) fn read(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let path = site.arg(cx, 0);
    let path = ops::to_string(cx, path)?;
    let path = cx.heap.string_text(path.as_string().unwrap());
    let Some(text) = cx.host.hooks.read_file(&path) else {
        let message = format!("could not read '{path}'");
        return Err(error::throw(cx, ErrorKind::Error, &message));
    };
    crate::builtins::string_text(cx, &text)
}

pub(crate) fn eval_script(cx: &mut Cx<'_>, site: CallSite) -> Result<Value, Throw> {
    let source = site.arg(cx, 0);
    let source = ops::to_string(cx, source)?;
    let units = ops::units(cx.heap, source.as_string().unwrap());
    run(cx, &units, CompileKind::Script)
}

#[cfg(test)]
mod tests {
    use crate::{Runtime, RuntimeOptions};

    #[test]
    fn a_compilation_holds_each_atom_once_until_it_ends() {
        let mut runtime = Runtime::new(RuntimeOptions::default()).unwrap();
        let mut compiler = runtime.transient_compiler();
        let mark = compiler.heap().held_atoms_mark();
        let atom = compiler.heap_mut().intern("held once").unwrap();
        for _ in 0..3 {
            assert_eq!(compiler.heap_mut().intern("held once").unwrap(), atom);
        }
        assert_eq!(
            compiler.heap_mut().intern_latin1(b"held once").unwrap(),
            atom
        );
        assert_eq!(compiler.heap().held_atoms_mark(), mark + 1);
        // A reborrow (a host callback's view) ends nothing when dropped.
        {
            let mut view = compiler.reborrow();
            view.heap_mut().intern("seen by the view").unwrap();
        }
        compiler.heap_mut().collect();
        assert_eq!(compiler.heap().string_text(atom), "held once");
        assert_eq!(compiler.heap().held_atoms_mark(), mark + 2);
        drop(compiler);
        assert_eq!(runtime.heap().held_atoms_mark(), mark);
    }
}
