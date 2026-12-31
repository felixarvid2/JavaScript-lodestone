//! The main loop: one `match` on the typed opcode, registers read as
//! `registers[base + r]`, inline `Int32` and double fast paths, and
//! `#[inline(never)]` slow paths in [`ops`] and [`property`]. Calls, returns
//! and `new` on bytecode functions stay in the loop; a throw unwinds through
//! the handler tables.

use crate::vm::wording;
use alloc::rc::Rc;
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::cmp::Ordering;

use super::arguments;
use super::error::{self, ErrorKind};
use super::ic::{self, FIELD_NO_SITE, GLOBAL_NO_SITE, IcEntry, IcKind};
use super::native::{self, CallSite};
use super::number;
use super::ops::{self, Arith, Relation, Unary};
use super::property;
use super::regexp;
use super::typed;
use super::{Cx, Frame, SPAN, Throw, frame_flags};
use crate::builtins::Native;
use crate::bytecode::opcode::global as global_flags;
use crate::bytecode::{Capture, CodeStore, CodeUnit, CodeUnitId, Insn, Opcode, UnitRef, flags};
use crate::heap::Heap;
use crate::heap::arena::Arena;
use crate::heap::atom::PropertyKey;
use crate::heap::object::{FunctionRecord, Internal, NONE, ObjectHeader, ObjectKind};
use crate::runtime::{Intrinsic, Names};
use crate::shape::PropertyFlags;
use crate::value::{BytecodeId, ObjectId, ScopeId, ShapeId, Value};

mod call_plan;
mod combined;
mod walk;

pub(crate) use walk::Walk;

/// What a call's callee value is.
enum Callee {
    Bytecode(ObjectId, BytecodeId),
    Native(Native),
    /// A function of another realm: its call leaves the loop for one that
    /// switches realms.
    Foreign(u32),
    NotCallable,
}

#[inline]
fn callee(heap: &Heap, value: Value) -> Callee {
    let Some(object) = value.as_object() else {
        return Callee::NotCallable;
    };
    if heap.object_kind(object) != ObjectKind::Function {
        return Callee::NotCallable;
    }
    let record = heap.function_record(object);
    if record.realm != heap.realm {
        Callee::Foreign(record.realm)
    } else if record.bytecode != NONE {
        Callee::Bytecode(object, BytecodeId(record.bytecode))
    } else {
        match Native::from_index(record.native) {
            Some(native) => Callee::Native(native),
            None => Callee::NotCallable,
        }
    }
}

/// The value of `getter` for `receiver` as a `GetField` reads it, or a throw of [`Value::EMPTY`]
/// when the loop is to run it on a frame of its own ([`enter_getter`]), as it does a call: that
/// takes no second loop, and [`unwind_catchable`] sees it where the loop looks for throws anyway. A
/// getter that a plan completes, a native, bound or proxy one and one of another realm run here.
pub(super) fn getter_value(
    cx: &mut Cx<'_>,
    getter: Value,
    receiver: Value,
) -> Result<Value, Throw> {
    let bytecode = match callee(cx.heap, getter) {
        Callee::Bytecode(_, bytecode) => bytecode,
        Callee::Native(native) => return native_getter(cx, native, getter, receiver),
        _ if getter.is_undefined() => return Ok(getter),
        _ => return super::call(cx, getter, receiver, &[]),
    };
    let id = cx.heap.bytecode_unit(bytecode);
    if !id.is_dynamic() {
        let (unit, plan) = cx.static_code.call_entry(id);
        if !matches!(plan, crate::bytecode::call_plan::CallPlan::None) {
            let base = cx.heap.vm.top as usize;
            let value = call_plan::value(cx, unit, plan, base, 0, receiver, bytecode);
            if !value.is_empty() {
                return Ok(value);
            }
        }
    }
    cx.heap.vm.getter = (getter, receiver);
    Err(Throw(Value::EMPTY))
}

/// [`super::call`] of a native getter: with no arguments and its kind known, there is less to
/// pass on. Most properties of an embedder's objects are one.
#[inline]
fn native_getter(
    cx: &mut Cx<'_>,
    native: Native,
    function: Value,
    receiver: Value,
) -> Result<Value, Throw> {
    let base = cx.heap.vm.top;
    let at = base as usize;
    if !cx.heap.vm.reserve(at + 1) || !cx.heap.vm.enter_native() {
        return Err(error::stack_overflow(cx));
    }
    let vm = &mut cx.heap.vm;
    vm.registers[at] = receiver;
    vm.top = base + 1;
    let framed = !native.frameless();
    if framed {
        vm.natives.push(super::NativeSite {
            depth: vm.frames.len() as u32,
            pc: super::site_of(cx.site_pc),
            callee: function,
        });
    }
    let result = native::call(
        cx,
        native,
        CallSite {
            this: at,
            args: at + 1,
            argc: 0,
            construct: false,
            function,
            new_target: Value::UNDEFINED,
        },
    );
    if framed {
        cx.heap.vm.natives.pop();
    }
    cx.heap.vm.leave_native();
    cx.heap.vm.top = base;
    result
}

/// Enters the getter [`getter_value`] left for the `GetField a` before `pc`: its frame starts
/// above the running one's registers and returns to `a`.
#[inline]
fn enter_getter(cx: &mut Cx<'_>, a: u8, pc: usize) -> Result<Resume, Throw> {
    let (getter, receiver) = cx.heap.vm.getter;
    let Callee::Bytecode(function, bytecode) = callee(cx.heap, getter) else {
        unreachable!("a bytecode getter");
    };
    let caller = cx.heap.vm.frames.last().expect("a frame").base;
    let dst = caller + u32::from(a);
    let base = cx.heap.vm.top;
    if !cx.heap.vm.reserve(base as usize + 1) {
        return Err(error::stack_overflow(cx));
    }
    let id = cx.heap.bytecode_unit(bytecode);
    let unit = cx.unit(id);
    let frame = Frame {
        unit: id,
        function,
        bytecode,
        base,
        return_pc: pc as u32,
        return_dst: dst,
        argc: 0,
        flags: 0,
    };
    match enter_frame(cx, &unit, &frame, receiver) {
        // The loop writes the receiver once more as it takes the frame up.
        Ok(()) => Ok(Resume {
            pc: 0,
            dst: base,
            value: cx.heap.vm.registers[base as usize],
        }),
        Err(throw) => entry_failed(cx, &unit, throw, false).map(|value| Resume {
            pc: pc as u32,
            dst,
            value,
        }),
    }
}

/// Pushes a frame for a bytecode function whose window starts at `base`, where
/// `this` and `frame.argc` arguments already are. Clears the rest of the window
/// (missing parameters, locals, temporaries) and coerces a sloppy function's
/// `undefined` or `null` receiver to the global object. A function that reads
/// its actual arguments keeps the ones past its parameters above its registers,
/// where `NewArguments` and `Rest` find them.
#[inline]
fn enter(cx: &mut Cx<'_>, unit: &CodeUnit, frame: Frame) -> Result<(), Throw> {
    let this = cx.heap.vm.registers[frame.base as usize];
    enter_frame(cx, unit, &frame, this)
}

/// A call whose frame could not be entered (`throw`, a stack overflow): an
/// async function's call returns its promise rejected with it, as
/// QuickJS's `js_async_function_call` makes the promise before the body's
/// `JS_CallInternal` overflows. A tail call keeps the throw.
#[cold]
#[inline(never)]
fn entry_failed(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    throw: Throw,
    tail: bool,
) -> Result<Value, Throw> {
    if tail || !unit.has(flags::ASYNC) || unit.has(flags::GENERATOR) || !error::catchable(cx) {
        return Err(throw);
    }
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(throw.0);
    let prototype = cx.realm.intrinsic(Intrinsic::PromisePrototype);
    let promise = super::jobs::new_promise(cx, prototype);
    cx.heap.roots().truncate(mark);
    let promise = promise?;
    super::jobs::reject_promise(cx, promise, throw.0);
    Ok(Value::object(promise))
}

/// The loop's own calls: prepares the registers of a call of `unit` and
/// publishes its frame. The heap is borrowed once and the window checked
/// once. Polling, growth and receiver allocation are left to
/// [`enter_plain_slow`]. The parts of the frame come one by one: a frame
/// made first and then copied would wait for the stores that made it.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn enter_plain(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    id: CodeUnitId,
    function: ObjectId,
    bytecode: BytecodeId,
    base: usize,
    argc: u8,
    this: Value,
    return_pc: usize,
    return_dst: usize,
) -> Result<(), Throw> {
    /// What the clearing writes at once.
    const BLOCK: usize = 4;
    const _: () = assert!(BLOCK <= SPAN);
    let slow = |cx: &mut Cx<'_>| {
        enter_plain_slow(
            cx, unit, id, function, bytecode, base, argc, this, return_pc, return_dst,
        )
    };
    let vm = &mut cx.heap.vm;
    let parameters = unit.parameter_count as usize;
    let count = unit.register_count as usize;
    if vm.poll > 1
        && unit.ic_base().is_some()
        && (argc as usize <= parameters || !unit.has(flags::ARGUMENTS))
        && let Some(window) = vm.registers.get_mut(base..base + count + SPAN)
        && vm.frames.len() < vm.frames.capacity()
    {
        let receiver = if this.is_undefined() && !unit.has(flags::STRICT) {
            Value::object(cx.realm.global_this())
        } else if this.as_object().is_some() || unit.has(flags::STRICT) {
            this
        } else {
            return slow(cx);
        };
        vm.poll -= 1;
        window[0] = receiver;
        // The last block may reach past the frame, into registers that hold
        // nothing.
        let mut at = 1 + (argc as usize).min(parameters);
        while at < count {
            window[at..at + BLOCK].copy_from_slice(&[Value::UNDEFINED; BLOCK]);
            at += BLOCK;
        }
        vm.top = (base + count) as u32;
        vm.frames.push(Frame {
            unit: id,
            function,
            bytecode,
            base: base as u32,
            return_pc: return_pc as u32,
            return_dst: return_dst as u32,
            argc: u32::from(argc),
            flags: 0,
        });
        return Ok(());
    }
    slow(cx)
}

#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn enter_plain_slow(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    id: CodeUnitId,
    function: ObjectId,
    bytecode: BytecodeId,
    base: usize,
    argc: u8,
    this: Value,
    return_pc: usize,
    return_dst: usize,
) -> Result<(), Throw> {
    let top = prepare_frame(cx, unit, base, argc as usize, this, function)?;
    cx.heap.vm.frames.push(Frame {
        unit: id,
        function,
        bytecode,
        base: base as u32,
        return_pc: return_pc as u32,
        return_dst: return_dst as u32,
        argc: u32::from(argc),
        flags: 0,
    });
    cx.heap.vm.top = top;
    Ok(())
}

/// Admit a non-allocating entry before preparing its registers. Keeping all
/// polling, growth and receiver allocation in the miss path avoids carrying
/// call operands through helpers that can mutate the whole execution context.
#[inline(always)]
fn prepare_frame(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    base: usize,
    argc: usize,
    this: Value,
    function: ObjectId,
) -> Result<u32, Throw> {
    let parameters = unit.parameter_count as usize;
    let end = base + unit.register_count as usize;
    let vm = &mut cx.heap.vm;
    if vm.poll > 1
        && unit.ic_base().is_some()
        && end + SPAN <= vm.registers.len()
        && !(unit.has(flags::ARGUMENTS) && argc > parameters)
    {
        let receiver = if unit.has(flags::STRICT) || this.as_object().is_some() {
            this
        } else if this.is_undefined() || this.is_null() {
            Value::object(cx.realm.global_this())
        } else {
            return prepare_frame_slow(cx, unit, base, argc, this, function);
        };
        vm.poll -= 1;
        let first = base + 1 + argc.min(parameters);
        vm.registers[first..end].fill(Value::UNDEFINED);
        vm.registers[base] = receiver;
        return Ok(end as u32);
    }
    prepare_frame_slow(cx, unit, base, argc, this, function)
}

/// Prepares the window before publishing its frame. The ordinary call builds
/// its continuation only after these fallible operations have succeeded.
#[cold]
#[inline(never)]
fn prepare_frame_slow(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    base: usize,
    argc: usize,
    this: Value,
    function: ObjectId,
) -> Result<u32, Throw> {
    let poll = &mut cx.heap.vm.poll;
    *poll -= 1;
    if *poll == 0 {
        error::poll_interrupts(cx)?;
    }
    if unit.ic_base().is_none() {
        // The caller still roots the arguments and new.target in the
        // register file. The frame does not yet root the callee or a
        // freshly constructed receiver. Leave the range pending on OOM.
        cx.heap
            .activate_image_caches(unit, &[Value::object(function), this])
            .map_err(|err| error::heap_error(cx, err))?;
    }
    cx.heap.vm.registers[base] = this;
    let parameters = unit.parameter_count as usize;
    let registers_end = base + unit.register_count as usize;
    if unit.has(flags::ARGUMENTS) && argc > parameters {
        return prepare_extra_frame(cx, unit, base, argc, this, function);
    }
    if !cx.heap.vm.reserve(registers_end) {
        return Err(error::stack_overflow(cx));
    }
    initialize_window(
        cx,
        unit,
        base,
        argc.min(parameters),
        registers_end,
        registers_end,
        this,
        function,
    )?;
    Ok(registers_end as u32)
}

/// Only a function that reads its extra actual arguments needs to preserve
/// them above its registers. Ordinary entry neither computes nor moves them.
#[cold]
#[inline(never)]
fn prepare_extra_frame(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    base: usize,
    argc: usize,
    this: Value,
    function: ObjectId,
) -> Result<u32, Throw> {
    let parameters = unit.parameter_count as usize;
    let registers_end = base + unit.register_count as usize;
    let end = registers_end + argc - parameters;
    if !cx.heap.vm.reserve(end) {
        return Err(error::stack_overflow(cx));
    }
    keep_extra_arguments(cx, base + 1 + parameters..base + 1 + argc, registers_end);
    initialize_window(
        cx,
        unit,
        base,
        parameters,
        registers_end,
        end,
        this,
        function,
    )?;
    Ok(end as u32)
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn initialize_window(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    base: usize,
    arguments: usize,
    registers_end: usize,
    root_end: usize,
    this: Value,
    function: ObjectId,
) -> Result<(), Throw> {
    let registers = &mut cx.heap.vm.registers;
    let first = base + 1 + arguments;
    registers[first..registers_end].fill(Value::UNDEFINED);
    if !unit.has(flags::STRICT) {
        if this.is_undefined() || this.is_null() {
            registers[base] = Value::object(cx.realm.global_this());
        } else if this.as_object().is_none() {
            box_receiver(cx, base, root_end, function)?;
        }
    }
    Ok(())
}

#[inline(always)]
fn enter_frame(cx: &mut Cx<'_>, unit: &CodeUnit, frame: &Frame, this: Value) -> Result<(), Throw> {
    let end = prepare_frame(
        cx,
        unit,
        frame.base as usize,
        frame.argc as usize,
        this,
        frame.function,
    )?;
    cx.heap.vm.frames.push(*frame);
    cx.heap.vm.top = end;
    Ok(())
}

/// A sloppy function's primitive receiver becomes its wrapper object; the
/// window is rooted for the allocation.
#[cold]
#[inline(never)]
fn box_receiver(cx: &mut Cx<'_>, base: usize, end: usize, function: ObjectId) -> Result<(), Throw> {
    let top = cx.heap.vm.top;
    cx.heap.vm.top = top.max(end as u32);
    let this = cx.heap.vm.registers[base];
    // The callee's operand was replaced with its receiver, but the frame is
    // not published yet. Boxing may collect an otherwise temporary closure.
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(function));
    let result = super::object::to_object(cx, this);
    cx.heap.roots().truncate(mark);
    cx.heap.vm.top = top;
    cx.heap.vm.registers[base] = Value::object(result?);
    Ok(())
}

/// Sets `top` for a frame that resumes after a return or an unwind. The
/// registers between the finished frame's end and the resuming frame's are
/// dead (they lie above the call's base) but were not roots while the frame
/// ran, so a collection since may have freed what they name: the part at or
/// above `stale_from` is cleared before it becomes roots again.
#[inline]
fn raise_top(cx: &mut Cx<'_>, end: u32) {
    let vm = &mut cx.heap.vm;
    if end > vm.top && vm.stale_from < end {
        let from = vm.top.max(vm.stale_from);
        clear_registers(cx, from as usize..end as usize);
        cx.heap.vm.stale_from = end;
    }
    cx.heap.vm.top = end;
}

/// [`raise_top`] for the frame on top.
#[inline(never)]
fn restore_roots(cx: &mut Cx<'_>) {
    let frame = top_frame(&cx.heap.vm.frames);
    let end = frame_end(&frame, &cx.unit(frame.unit));
    raise_top(cx, end);
}

#[inline(never)]
fn clear_registers(cx: &mut Cx<'_>, range: core::ops::Range<usize>) {
    cx.heap.vm.registers[range].fill(Value::UNDEFINED);
}

/// Moves the arguments past a function's parameters above its registers.
#[cold]
#[inline(never)]
fn keep_extra_arguments(cx: &mut Cx<'_>, extras: core::ops::Range<usize>, to: usize) {
    cx.heap.vm.registers.copy_within(extras, to);
}

/// The end of a frame's registers: its window, plus the extra arguments a
/// function that reads them keeps above it.
#[inline]
pub(super) fn frame_end(frame: &Frame, unit: &CodeUnit) -> u32 {
    let mut end = frame.base + u32::from(unit.register_count);
    if unit.has(flags::ARGUMENTS) {
        end += frame.argc.saturating_sub(u32::from(unit.parameter_count));
    }
    end
}

/// The frames an async function can start above. Each level of an endless
/// recursion that ends in an `await` leaves a promise and a record behind:
/// at the depth plain calls reach they would take hundreds of megabytes.
const MAX_ASYNC_DEPTH: usize = 1 << 16;

/// The opcodes that no hot path runs: accessor and spill-scope accesses,
/// `arguments`, rest parameters, `new.target`, regular-expression literals,
/// `for-in` setup, spread elements and unsupported constructs. Kept out of the
/// loop, which they would otherwise grow past its size gate; each writes its
/// own result register.
#[inline(never)]
fn rare_op(cx: &mut Cx<'_>, frame: &Frame, unit: &CodeUnit, insn: Insn) -> Result<(), Throw> {
    let insn = unit.resolve(insn);
    let base = frame.base as usize;
    let reg = |cx: &Cx<'_>, register: u8| cx.heap.vm.registers[base + register as usize];
    let (register, value) = match insn.op {
        Opcode::AsyncStart => {
            let frames = &mut cx.heap.vm.frames;
            frames.last_mut().expect("the async frame").flags |= frame_flags::ASYNC;
            if frames.len() > MAX_ASYNC_DEPTH {
                return Err(error::stack_overflow(cx));
            }
            return Ok(());
        }
        Opcode::DefineGetter | Opcode::DefineSetter => {
            let object = reg(cx, insn.a).as_object().expect("a literal object");
            let function = reg(cx, insn.b);
            let setter = insn.op == Opcode::DefineSetter;
            let flags = PropertyFlags::accessor(true, true);
            return property::define_accessor(cx, object, insn.key(), function, setter, flags);
        }
        Opcode::DefineField => {
            let object = reg(cx, insn.a).as_object().expect("an object");
            let value = reg(cx, insn.b);
            return property::define(cx, object, insn.key(), value);
        }
        Opcode::DefineElem => {
            let object = reg(cx, insn.a).as_object().expect("an object");
            let (key, value) = (reg(cx, insn.b), reg(cx, insn.c));
            let key = ops::to_property_key(cx, key)?;
            return property::define(cx, object, key, value);
        }
        Opcode::DeleteField => {
            let object = reg(cx, insn.b);
            let deleted = property::delete(cx, object, insn.key(), unit.has(flags::STRICT))?;
            (insn.a, Value::bool(deleted))
        }
        Opcode::DeleteElem => {
            let (object, key) = (reg(cx, insn.b), reg(cx, insn.c));
            let deleted = delete_elem(cx, object, key, unit.has(flags::STRICT))?;
            (insn.a, Value::bool(deleted))
        }
        Opcode::DefineGlobal => {
            let value = reg(cx, insn.a);
            let configurable = insn.b & global_flags::EVAL != 0;
            return define_global(cx, insn.key(), value, true, configurable);
        }
        Opcode::DeclareGlobal
        | Opcode::DeclareGlobalLet
        | Opcode::DeclareGlobalConst
        | Opcode::CheckGlobalVar
        | Opcode::CheckGlobalLexical => return declare_global(cx, insn),
        Opcode::DeleteGlobal => (insn.a, delete_global(cx, insn.key())?),
        Opcode::ToTemplateString => {
            let value = reg(cx, insn.b);
            let value = if value.as_object().is_some() || value.as_symbol().is_some() {
                ops::to_string(cx, value)?
            } else {
                value
            };
            (insn.a, value)
        }
        Opcode::NewSpill => (insn.a, new_spill(cx, insn.imm)?),
        Opcode::LoadSlot => {
            let spill = cell(reg(cx, insn.b));
            (insn.a, cx.heap.scope_get(spill, 0, insn.imm))
        }
        Opcode::StoreSlot => {
            let (value, spill) = (reg(cx, insn.a), cell(reg(cx, insn.b)));
            cx.heap.scope_set(spill, 0, insn.imm, value);
            return Ok(());
        }
        Opcode::NewArguments => {
            let mapped = insn.imm != 0;
            (insn.a, arguments::new_arguments(cx, frame, unit, mapped)?)
        }
        Opcode::Rest => (insn.a, arguments::rest(cx, frame, unit, insn.imm as usize)?),
        Opcode::LoadNewTarget => {
            let target = if frame.flags & frame_flags::CONSTRUCT != 0 {
                Value::object(frame.function)
            } else {
                Value::UNDEFINED
            };
            (insn.a, target)
        }
        Opcode::NewRegExp => (insn.a, regexp::new_regexp(cx, frame.bytecode, insn.imm)?),
        Opcode::NewArrayK => (insn.a, new_array_constants(cx, frame.bytecode, insn)?),
        Opcode::InitField => {
            let object = reg(cx, insn.a);
            let value = reg(cx, insn.b);
            let id = object.as_object().expect("a literal object");
            property::define(cx, id, insn.key(), value)?;
            (insn.a, object)
        }
        Opcode::ReserveIndices => {
            let object = reg(cx, insn.a);
            let id = object.as_object().expect("a literal object");
            if insn.c == 0 {
                cx.heap.reserve_elements(id, insn.imm)
            } else {
                cx.heap.reserve_sparse(id, insn.imm as usize)
            }
            .map_err(|error| error::heap_error(cx, error))?;
            (insn.a, object)
        }
        Opcode::FinishObjectLit => {
            let value = reg(cx, insn.a);
            let object = value.as_object().expect("a literal object");
            let creator = unit.code[insn.imm as usize];
            let site = unit.active_ic_base() + creator.c as usize;
            let shape = cx.heap.shape_of(object).index();
            if creator.c == FIELD_NO_SITE || cx.heap.ics.entry(site).w0 != shape {
                let filled = creator.c != FIELD_NO_SITE
                    && cx.heap.ics.record(
                        site,
                        IcEntry {
                            w0: shape,
                            w1: NONE,
                            w2: NONE,
                            w3: NONE,
                        },
                    );
                cx.heap.ics.count_miss(site, filled);
            }
            (insn.a, value)
        }
        Opcode::ForInStart => {
            let value = reg(cx, insn.b);
            (insn.a, property::for_in_start(cx, value)?)
        }
        Opcode::AppendSpread => {
            let (array, index, source) = (reg(cx, insn.a), reg(cx, insn.b), reg(cx, insn.c));
            (insn.b, arguments::append_spread(cx, array, index, source)?)
        }
        Opcode::HasBinding | Opcode::DeleteBinding | Opcode::NewVarObject | Opcode::DefineVar => {
            return super::environment::environment_op(cx, frame, insn);
        }
        Opcode::Dispose => return super::dispose::dispose_op(cx, frame, insn),
        Opcode::ThrowInternal => {
            let message = property::key_text(cx.heap, insn.key());
            return Err(error::throw(cx, ErrorKind::Internal, &message));
        }
        Opcode::CheckCtor => {
            if reg(cx, insn.a).is_undefined() {
                return Err(error::worded(
                    cx,
                    "class constructors must be invoked with 'new'",
                    |cx| {
                        let frame = cx.heap.vm.frames.last();
                        let class = frame
                            .and_then(|frame| wording::name_of(cx, frame.function))
                            .unwrap_or_default();
                        format!("Class constructor {class} cannot be invoked without 'new'")
                    },
                ));
            }
            return Ok(());
        }
        Opcode::ToObject => {
            let value = reg(cx, insn.b);
            if (value.is_null() || value.is_undefined()) && wording::browser(cx) {
                return Err(error::worded(cx, "", |cx| {
                    let pc = super::site_of(cx.site_pc) as usize;
                    wording::destructured(cx, pc, value)
                }));
            }
            let object = super::object::to_object(cx, value)?;
            (insn.a, Value::object(object))
        }
        Opcode::SetProto => {
            let (object, prototype) = (reg(cx, insn.a), reg(cx, insn.b));
            let object = object.as_object().expect("an object");
            if prototype.as_object().is_some() || prototype.is_null() {
                super::object::ordinary_set_prototype_of(cx, object, prototype)?;
            }
            return Ok(());
        }
        Opcode::DefineMethod => {
            let (object, function) = (reg(cx, insn.a), reg(cx, insn.b));
            let object = object.as_object().expect("an object");
            return define_method(cx, object, insn.key(), function, u32::from(insn.c));
        }
        Opcode::DefineMethodComputed => {
            let (object, key, function) = (reg(cx, insn.a), reg(cx, insn.b), reg(cx, insn.c));
            let object = object.as_object().expect("an object");
            let key = ops::to_property_key(cx, key)?;
            return define_method(cx, object, key, function, insn.imm);
        }
        Opcode::SetFunctionName => {
            let (function, key) = (reg(cx, insn.a), reg(cx, insn.b));
            let Some(function) = function.as_object() else {
                return Ok(());
            };
            let key = ops::to_property_key(cx, key)?;
            let mark = cx.heap.roots().mark();
            cx.heap.roots().push(key.to_value());
            let named = set_function_name(cx, function, key, "", false);
            cx.heap.roots().truncate(mark);
            return named;
        }
        Opcode::ThrowType => {
            let message = property::key_text(cx.heap, insn.key());
            return Err(error::type_error(cx, &message));
        }
        Opcode::ThrowReference => {
            let message = property::key_text(cx.heap, insn.key());
            return Err(error::throw(cx, ErrorKind::Reference, &message));
        }
        Opcode::ThrowRedeclaration => {
            return Err(key_error(
                cx,
                ErrorKind::Syntax,
                insn,
                "redeclaration of '",
                "'",
            ));
        }
        Opcode::ImportCall | Opcode::ImportDefer | Opcode::ImportSource => {
            let (specifier, options) = (reg(cx, insn.b), reg(cx, insn.c));
            let phase = match insn.op {
                Opcode::ImportDefer => super::module::ImportPhase::Defer,
                Opcode::ImportSource => super::module::ImportPhase::Source,
                _ => super::module::ImportPhase::Evaluation,
            };
            (
                insn.a,
                super::module::import(cx, frame.function, specifier, options, phase)?,
            )
        }
        Opcode::ConcatN => {
            let operands = base + insn.b as usize..base + (insn.b as u32 + insn.imm) as usize;
            let value = match ops::join_short_strings(cx.heap, operands.clone()) {
                Some(result) => result.map_err(|error| error::heap_error(cx, error))?,
                None => {
                    let operands = cx.heap.vm.registers[operands].to_vec();
                    ops::concat_n(cx, &operands)?
                }
            };
            (insn.a, value)
        }
        Opcode::LoadHomeObject => {
            let home = cx.heap.function_record(frame.function).home_object;
            let home = if home == NONE {
                Value::UNDEFINED
            } else {
                Value::object(ObjectId(home))
            };
            (insn.a, home)
        }
        _ => unreachable!("{} is not a rare form", insn.op.name()),
    };
    cx.heap.vm.registers[base + register as usize] = value;
    Ok(())
}

/// `DefineMethod`: a method, getter or setter of a literal or a class,
/// with `object` as its home object and its name from the key.
#[inline(never)]
pub(super) fn define_method(
    cx: &mut Cx<'_>,
    object: ObjectId,
    key: PropertyKey,
    function: Value,
    method_flags: u32,
) -> Result<(), Throw> {
    use crate::bytecode::opcode::method;
    let function_object = function.as_object().expect("a method closure");
    // A computed key converted just now may be an atom nothing else holds,
    // and naming the function allocates.
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(key.to_value());
    if cx.heap.object_kind(function_object) == ObjectKind::Function {
        cx.heap.function_record_mut(function_object).home_object = object.index();
    }
    let prefix = if method_flags & method::GETTER != 0 {
        "get "
    } else if method_flags & method::SETTER != 0 {
        "set "
    } else {
        ""
    };
    if let Err(throw) = set_function_name(cx, function_object, key, prefix, true) {
        cx.heap.roots().truncate(mark);
        return Err(throw);
    }
    let enumerable = method_flags & method::ENUMERABLE != 0;
    let descriptor = if method_flags & method::GETTER != 0 {
        super::object::Descriptor {
            get: Some(function),
            enumerable: Some(enumerable),
            configurable: Some(true),
            ..Default::default()
        }
    } else if method_flags & method::SETTER != 0 {
        super::object::Descriptor {
            set: Some(function),
            enumerable: Some(enumerable),
            configurable: Some(true),
            ..Default::default()
        }
    } else {
        super::object::Descriptor::data(function, true, enumerable, true)
    };
    let defined = super::object::define_property_or_throw(cx, object, key, &descriptor);
    cx.heap.roots().truncate(mark);
    defined
}

/// `SetFunctionName(function, key, prefix)`: the key's text (a symbol's
/// description in brackets) after `prefix`. Unless `always`, only a
/// function whose `name` is absent or empty is named.
#[inline(never)]
pub(crate) fn set_function_name(
    cx: &mut Cx<'_>,
    function: ObjectId,
    key: PropertyKey,
    prefix: &str,
    always: bool,
) -> Result<(), Throw> {
    if cx.heap.is_pending_closure(function) {
        // A unit named where its closure is created already holds the name:
        // a named function keeps it unless `always`, and a method's is its
        // key.
        let bytecode = cx.heap.function_bytecode(function).expect("a closure");
        let pending = cx.unit(cx.heap.bytecode_unit(bytecode)).name_atom;
        match pending {
            Some(name) if !always && cx.heap.string_len(name) > 0 => return Ok(()),
            Some(name) if prefix.is_empty() && key == PropertyKey::atom(name) => return Ok(()),
            _ => super::object::materialize(cx, function)?,
        }
    }
    let names = cx.realm.names;
    let name_key = Names::key(names.name);
    // The common case: an anonymous closure named by an atom. Its own
    // `name` slot holds the empty atom with the attributes the definition
    // gives, so the slot takes the atom as is.
    if prefix.is_empty()
        && let crate::heap::atom::KeyKind::String(id) = key.kind()
        && let Some((slot, flags)) = cx.heap.lookup_own(function, name_key)
        && flags == PropertyFlags::data(false, false, true)
        && cx.heap.get_slot(function, slot) == Value::string(names.empty)
    {
        cx.heap.set_slot(function, slot, Value::string(id));
        return Ok(());
    }
    if !always {
        match super::object::ordinary_get_own(cx, function, name_key) {
            None => {}
            Some(descriptor)
                if descriptor
                    .value
                    .and_then(Value::as_string)
                    .is_some_and(|name| cx.heap.string_len(name) == 0) => {}
            Some(_) => return Ok(()),
        }
    }
    let mut text: Vec<u16> = prefix.encode_utf16().collect();
    match key.kind() {
        crate::heap::atom::KeyKind::Index(index) => text.extend(index.to_string().encode_utf16()),
        crate::heap::atom::KeyKind::String(id) => text.extend(cx.heap.string(id).repr().units()),
        crate::heap::atom::KeyKind::Symbol(symbol) => {
            if let Some(description) = cx.heap.symbol_description(symbol) {
                text.push(u16::from(b'['));
                text.extend(cx.heap.string(description).repr().units());
                text.push(u16::from(b']'));
            }
        }
    }
    let name = crate::builtins::string_units(cx, &text)?;
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(name);
    let descriptor = super::object::Descriptor::data(name, false, false, true);
    let result = super::object::define_property_or_throw(cx, function, name_key, &descriptor);
    cx.heap.roots().truncate(mark);
    result
}

/// Rewrites a call of `Function.prototype.call` or `apply`: the receiver
/// `function` becomes the callee, the window moves onto the `thisArg`, and
/// `apply`'s list replaces it from the next register. Repeats while the new
/// callee is one of the two. Returns the callee, the window, `this`, the
/// argument count, and for a bytecode callee the frame flag recording what it
/// went through: `VIA_CALL` or `VIA_APPLY` for one, the side table
/// (`VIA_CHAIN`) for a chain. A native callee finds them in `ViaCalls::calls`.
#[inline(never)]
#[allow(clippy::type_complexity)]
fn rewrite_call(
    cx: &mut Cx<'_>,
    base: usize,
    mut window: usize,
    mut function: Value,
    mut this: Value,
    mut argc: usize,
) -> Result<(Callee, Value, usize, Value, usize, u8), Throw> {
    // The first `call` or `apply` stays local: the common rewrite records
    // nothing on the heap.
    let mut first = (Value::UNDEFINED, 0);
    let mut count = 0usize;
    loop {
        let target = callee(cx.heap, function);
        let Callee::Native(native @ (Native::FunctionCall | Native::FunctionApply)) = target else {
            match target {
                Callee::Bytecode(..) if count == 1 => {
                    return Ok((target, function, window, this, argc, first.1));
                }
                Callee::Bytecode(..) => {
                    super::via::enter_bytecode(cx);
                    return Ok((target, function, window, this, argc, frame_flags::VIA_CHAIN));
                }
                // A frameless native lists nothing; `call_other` lists them
                // while anything else runs.
                Callee::Native(native) if native.frameless() => super::via::abandon(cx),
                _ if count == 1 => super::via::begin(cx, first.0),
                _ => {}
            }
            return Ok((target, function, window, this, argc, 0));
        };
        match count {
            0 => {
                let flag = if native == Native::FunctionCall {
                    frame_flags::VIA_CALL
                } else {
                    frame_flags::VIA_APPLY
                };
                first = (function, flag);
            }
            1 => {
                super::via::begin(cx, first.0);
                super::via::record(cx, function);
            }
            _ => super::via::record(cx, function),
        }
        count += 1;
        let apply = function;
        function = this;
        window += 1;
        let at = base + window;
        let result = if native == Native::FunctionCall {
            arguments::call_window(cx, at, argc)
        } else {
            // A throw reading the list lists `apply` in the backtrace.
            cx.heap.vm.natives.push(super::NativeSite {
                depth: cx.heap.vm.frames.len() as u32,
                pc: super::site_of(cx.site_pc),
                callee: apply,
            });
            let result = arguments::apply_window(cx, at, argc);
            cx.heap.vm.natives.pop();
            result
        };
        argc = result.inspect_err(|_| super::via::abandon(cx))?;
        this = cx.heap.vm.registers[at];
    }
}

/// Rewrites a call of a bound function whose target is bytecode into a call of
/// the target, so that recursion through `bind` takes no native stack: the
/// arguments in the window at `at` move up to make room for the bound ones.
/// Returns the callee, its function, `this` and the argument count; `None` for
/// anything else, with the window untouched.
#[inline(never)]
fn rewrite_bound(
    cx: &mut Cx<'_>,
    at: usize,
    function: Value,
    mut argc: usize,
) -> Result<Option<(Callee, Value, Value, usize)>, Throw> {
    let bound_function = |heap: &Heap, function: Value| {
        function
            .as_object()
            .filter(|&object| heap.object_kind(object) == ObjectKind::BoundFunction)
    };
    let mut last = function;
    while let Some(object) = bound_function(cx.heap, last) {
        last = cx.heap.internal(object).slots[0];
    }
    if last == function || !matches!(callee(cx.heap, last), Callee::Bytecode(..)) {
        return Ok(None);
    }
    let mut function = function;
    let mut this = Value::UNDEFINED;
    while let Some(object) = bound_function(cx.heap, function) {
        let bound = cx.heap.internal(object).slots.len() - 2;
        let end = at + 1 + bound + argc;
        if !cx.heap.vm.reserve(end) {
            return Err(error::stack_overflow(cx));
        }
        let heap = &mut *cx.heap;
        let payload = heap.objects.get(object.index()).payload;
        let slots = &heap.payloads.internals.get(payload).slots;
        let registers = &mut heap.vm.registers;
        registers.copy_within(at + 1..at + 1 + argc, at + 1 + bound);
        this = slots[1];
        registers[at] = this;
        registers[at + 1..at + 1 + bound].copy_from_slice(&slots[2..]);
        function = slots[0];
        argc += bound;
        heap.vm.top = heap.vm.top.max(end as u32);
    }
    Ok(Some((callee(cx.heap, function), function, this, argc)))
}

/// Calls a native with its `this` in register `at` and its arguments after
/// it. The arguments may reach past the caller's registers (an `apply`), so
/// they are made roots for the call; the caller restores `top`.
#[inline]
#[allow(clippy::too_many_arguments)]
fn call_native(
    cx: &mut Cx<'_>,
    native: Native,
    at: usize,
    this: Value,
    argc: usize,
    construct: bool,
    function: Value,
    new_target: Value,
) -> Result<Value, Throw> {
    // A construction's window holds new.target in its first register;
    // a native constructor reads it from the site instead.
    cx.heap.vm.registers[at] = this;
    let end = (at + 1 + argc) as u32;
    cx.heap.vm.top = cx.heap.vm.top.max(end);
    native::call(
        cx,
        native,
        CallSite {
            this: at,
            args: at + 1,
            argc,
            construct,
            function,
            new_target,
        },
    )
}

/// A construction's receiver and `new.target` for a bytecode callee: a derived
/// constructor starts without one. `site` is the `New` instruction's cache,
/// used only when `new.target` is the callee.
#[inline(never)]
fn construct_this(
    cx: &mut Cx<'_>,
    frame: &Frame,
    function: Value,
    unit: &CodeUnit,
    site: Option<usize>,
) -> Result<(Value, Value), Throw> {
    let (object, at) = (frame.function, frame.base as usize);
    if !unit.has(flags::CONSTRUCTOR) {
        // The frame would have gone on after the `new`.
        let pc = (frame.return_pc as usize).saturating_sub(1);
        return Err(construct_failure(cx, function, pc));
    }
    let new_target = cx.heap.vm.registers[at];
    if unit.has(flags::DERIVED) {
        return Ok((Value::UNDEFINED, new_target));
    }
    let site = site.filter(|_| new_target == function);
    let receiver = construct_receiver(cx, object, new_target, unit.this_slots, site)?;
    Ok((receiver, new_target))
}

/// `ToPropertyKeyOf`'s conversion of an object key: a `null` or
/// `undefined` base throws first, with QuickJS's `OP_get_array_el3`
/// message.
#[inline(never)]
fn to_property_key_of(cx: &mut Cx<'_>, key: Value, base: Value) -> Result<PropertyKey, Throw> {
    if base.is_null() || base.is_undefined() {
        return Err(error::type_error(cx, "value has no property"));
    }
    ops::to_property_key(cx, key)
}

/// Whether the key of `base[key]` is not converted: the base throws first, and the conversion
/// of an object would run script.
fn throws_before_its_key(base: Value, key: Value) -> bool {
    (base.is_null() || base.is_undefined()) && key.as_object().is_some()
}

/// `object[key] = value`, off the fast path.
#[inline(never)]
fn set_elem(
    cx: &mut Cx<'_>,
    object: Value,
    key: Value,
    value: Value,
    strict: bool,
) -> Result<(), Throw> {
    if throws_before_its_key(object, key) {
        return Err(error::type_error(cx, "value has no property"));
    }
    let key = ops::to_property_key(cx, key)?;
    property::set(cx, object, key, value, strict)
}

/// `delete object[key]`.
#[inline(never)]
fn delete_elem(cx: &mut Cx<'_>, object: Value, key: Value, strict: bool) -> Result<bool, Throw> {
    if throws_before_its_key(object, key) {
        return Err(error::type_error(cx, "cannot convert to object"));
    }
    let key = ops::to_property_key(cx, key)?;
    property::delete(cx, object, key, strict)
}

/// A call or construction from the loop of a callee that is not bytecode:
/// a native, an exotic callable, or neither.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn call_other(
    cx: &mut Cx<'_>,
    target: Callee,
    function: Value,
    at: usize,
    this: Value,
    argc: usize,
    construct: bool,
    pc: usize,
) -> Result<Value, Throw> {
    let new_target = if construct {
        cx.heap.vm.registers[at]
    } else {
        Value::UNDEFINED
    };
    match target {
        Callee::Native(native) if native.frameless() && !construct => {
            call_native(cx, native, at, this, argc, construct, function, new_target)
        }
        Callee::Native(native) if !construct || native.is_constructor() => {
            // Reached through a rewritten `call` or `apply`: those natives
            // are listed below this one.
            let via = super::via::list(cx, pc);
            let site = super::NativeSite {
                depth: cx.heap.vm.frames.len() as u32,
                pc: pc as u32,
                callee: function,
            };
            cx.heap.vm.natives.push(site);
            let result = call_native(cx, native, at, this, argc, construct, function, new_target);
            cx.heap.vm.natives.pop();
            super::via::unlist(cx, via);
            result
        }
        Callee::Native(_) if wording::browser(cx) => Err(construct_failure(cx, function, pc)),
        Callee::Native(_) => Err(error::not_a_constructor(cx, function)),
        Callee::Foreign(_) => call_foreign(cx, function, at, this, argc, construct, new_target, pc),
        _ => {
            let callable = function.as_object().is_some_and(|object| {
                let flag = if construct {
                    crate::heap::object::flags::CONSTRUCTOR
                } else {
                    crate::heap::object::flags::CALLABLE
                };
                // QuickJS enters any proxy, which reports a non-callable
                // target after reading its `apply` trap.
                cx.heap.header(object).has(flag)
                    || (!construct && cx.heap.object_kind(object) == ObjectKind::Proxy)
            });
            if !callable {
                if construct {
                    return Err(construct_failure(cx, function, pc));
                }
                let via = super::via::list(cx, pc);
                let message = super::callee::message(cx, pc, function);
                let throw = error::type_error(cx, &message);
                super::via::unlist(cx, via);
                return Err(throw);
            }
            let via = super::via::list(cx, pc);
            let result = call_exotic(cx, function, at, this, argc, construct, new_target);
            super::via::unlist(cx, via);
            result
        }
    }
}

/// A call or construction from the loop of a function of another realm: it
/// runs through the re-entrant entry points, which switch realms. The caller
/// is placed in the backtrace as for any other such entry.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn call_foreign(
    cx: &mut Cx<'_>,
    function: Value,
    at: usize,
    this: Value,
    argc: usize,
    construct: bool,
    new_target: Value,
    pc: usize,
) -> Result<Value, Throw> {
    // The TypeError for a non-constructor is the caller's realm's.
    if construct && !super::object::is_constructor(cx, function) {
        return Err(construct_failure(cx, function, pc));
    }
    let via = super::via::list(cx, pc);
    cx.heap.vm.natives.push(super::NativeSite {
        depth: cx.heap.vm.frames.len() as u32,
        pc: pc as u32,
        callee: Value::UNDEFINED,
    });
    let result = call_exotic(cx, function, at, this, argc, construct, new_target);
    cx.heap.vm.natives.pop();
    super::via::unlist(cx, via);
    result
}

/// `new function(…)` from the loop at `pc` on a value that is not a
/// constructor: QuickJS's `JS_CallConstructor` message, except that a
/// spread `new` of a non-function goes through `apply`'s `not a function`.
#[cold]
#[inline(never)]
fn construct_failure(cx: &mut Cx<'_>, function: Value, pc: usize) -> Throw {
    let frame = *cx.heap.vm.frames.last().expect("a frame");
    let spread = cx.unit(frame.unit).code.get(pc).map(|insn| insn.op) == Some(Opcode::NewSpread);
    if wording::browser(cx) {
        return error::worded(cx, "", |cx| {
            let name = super::callee::named(cx, pc).unwrap_or_else(|| match function.as_object() {
                Some(_) => "(intermediate value)".into(),
                None => wording::shown(cx, function),
            });
            format!("{name} is not a constructor")
        });
    }
    if spread && !ops::is_callable(cx.heap, function) {
        return error::type_error(cx, "not a function");
    }
    error::construct_error(cx, function)
}

/// A call or construction of a callable that is neither bytecode nor a
/// native (a bound function or a proxy), from the loop: the arguments are
/// copied out of the window and the callee runs through the re-entrant
/// entry points.
#[cold]
#[inline(never)]
fn call_exotic(
    cx: &mut Cx<'_>,
    function: Value,
    at: usize,
    this: Value,
    argc: usize,
    construct: bool,
    new_target: Value,
) -> Result<Value, Throw> {
    let end = (at + 1 + argc) as u32;
    cx.heap.vm.top = cx.heap.vm.top.max(end);
    if construct {
        let args: Vec<Value> = cx.heap.vm.registers[at + 1..at + 1 + argc].to_vec();
        return super::construct(cx, function, &args, new_target);
    }
    let base = cx.heap.vm.top as usize;
    let end = base + 1 + argc;
    if !cx.heap.vm.reserve(end) {
        return Err(error::stack_overflow(cx));
    }
    let saved_top = cx.heap.vm.top;
    let registers = &mut cx.heap.vm.registers;
    registers[base] = this;
    registers.copy_within(at + 1..at + 1 + argc, base + 1);
    cx.heap.vm.top = end as u32;
    let result = call_from_rust(cx, function, base, argc);
    cx.heap.vm.top = saved_top;
    result
}

/// How entering a bytecode callee from the loop ended.
enum Entry {
    /// Its frame is on top.
    Entered,
    /// Creating the receiver of a construction threw, at the call.
    Threw(Throw),
    /// Entering the frame failed: [`entry_failed`]'s result for the call.
    Failed(Result<Value, Throw>),
}

/// Enters `frame` over `unit` for a call from the loop: for a construction
/// (its frame flags say so), the receiver first; `site` is the `New` cache.
#[inline(always)]
fn enter_callee<const CONSTRUCT: bool, const TAIL: bool>(
    cx: &mut Cx<'_>,
    unit: &CodeUnit,
    frame: &Frame,
    function: Value,
    mut this: Value,
    site: Option<usize>,
) -> Entry {
    let at = frame.base as usize;
    let mut new_target = Value::UNDEFINED;
    if CONSTRUCT {
        match construct_this(cx, frame, function, unit, site) {
            Ok(pair) => (this, new_target) = pair,
            Err(throw) => return Entry::Threw(throw),
        }
    }
    if let Err(throw) = enter_frame(cx, unit, frame, this) {
        return Entry::Failed(entry_failed(cx, unit, throw, TAIL));
    }
    if CONSTRUCT {
        write_new_target(cx, at, unit, new_target);
    }
    Entry::Entered
}

/// Writes `new.target` into the register a unit that reads it reserves: its
/// first local, right after the parameters.
#[inline]
fn write_new_target(cx: &mut Cx<'_>, base: usize, unit: &CodeUnit, new_target: Value) {
    if unit.has(flags::NEW_TARGET) {
        cx.heap.vm.registers[base + 1 + unit.parameter_count as usize] = new_target;
    }
}

/// Runs `function` with `this` in `registers[base]` and `argc` arguments
/// after it; [`super::call`] put them there.
pub(super) fn call_from_rust(
    cx: &mut Cx<'_>,
    function: Value,
    base: usize,
    argc: usize,
) -> Result<Value, Throw> {
    match callee(cx.heap, function) {
        Callee::Bytecode(object, bytecode) => {
            cx.heap.vm.frameless_native = false;
            let unit_id = cx.heap.bytecode_unit(bytecode);
            let unit = cx.unit(unit_id);
            let frame = Frame {
                unit: unit_id,
                function: object,
                bytecode,
                base: base as u32,
                return_pc: cx.site_pc,
                return_dst: 0,
                argc: argc as u32,
                flags: frame_flags::ENTRY,
            };
            if !cx.heap.vm.enter_native() {
                return Err(error::stack_overflow(cx));
            }
            let result = match enter(cx, &unit, frame) {
                Ok(()) => {
                    // A stub replaces itself on its first instruction:
                    // only the loop may hold the unit it runs.
                    drop(unit);
                    run(cx)
                }
                Err(throw) => entry_failed(cx, &unit, throw, false),
            };
            cx.heap.vm.leave_native();
            result
        }
        Callee::Native(native) => native_from_rust(
            cx,
            native,
            CallSite {
                this: base,
                args: base + 1,
                argc,
                construct: false,
                function,
                new_target: Value::UNDEFINED,
            },
        ),
        Callee::Foreign(realm) => foreign_from_rust(cx, realm, function, base, argc, None),
        Callee::NotCallable => {
            cx.heap.vm.frameless_native = false;
            call_exotic_from_rust(cx, function, base, argc)
        }
    }
}

/// [`call_from_rust`], or with a `new_target` [`construct_from_rust`], for a
/// function of another realm: enters `realm` and runs the call again there.
#[cold]
#[inline(never)]
fn foreign_from_rust(
    cx: &mut Cx<'_>,
    realm: u32,
    function: Value,
    base: usize,
    argc: usize,
    new_target: Option<Value>,
) -> Result<Value, Throw> {
    let this = cx.heap.vm.registers[base];
    let args = cx.heap.vm.registers[base + 1..base + 1 + argc].to_vec();
    let Some(new_target) = new_target else {
        return cx.in_realm(realm, |cx| super::call(cx, function, this, &args));
    };
    let outer = cx.heap.foreign_construct;
    cx.heap.foreign_construct = Some((cx.heap.vm.frames.len(), cx.heap.realm));
    let result = cx.in_realm(realm, |cx| {
        super::construct(cx, function, &args, new_target)
    });
    cx.heap.foreign_construct = outer;
    result
}

/// A native called from Rust: running, it is listed in a backtrace (QuickJS
/// gives every C function call a stack frame).
#[inline(never)]
fn native_from_rust(cx: &mut Cx<'_>, native: Native, site: CallSite) -> Result<Value, Throw> {
    let frameless = core::mem::take(&mut cx.heap.vm.frameless_native) || native.frameless();
    // Natives can call natives without bound (a long chain of iterator
    // helpers), so each call counts against the native stack.
    if !cx.heap.vm.enter_native() {
        return Err(error::stack_overflow(cx));
    }
    if frameless {
        let result = native::call(cx, native, site);
        cx.heap.vm.leave_native();
        return result;
    }
    cx.heap.vm.natives.push(super::NativeSite {
        depth: cx.heap.vm.frames.len() as u32,
        pc: super::site_of(cx.site_pc),
        callee: site.function,
    });
    let result = native::call(cx, native, site);
    cx.heap.vm.natives.pop();
    cx.heap.vm.leave_native();
    result
}

/// [`call_from_rust`] for a bound function or a callable proxy.
#[inline(never)]
fn call_exotic_from_rust(
    cx: &mut Cx<'_>,
    function: Value,
    base: usize,
    argc: usize,
) -> Result<Value, Throw> {
    let Some(object) = function.as_object() else {
        return Err(not_a_function(cx, function));
    };
    let this = cx.heap.vm.registers[base];
    match cx.heap.object_kind(object) {
        ObjectKind::BoundFunction => {
            if !cx.heap.vm.enter_native() {
                return Err(error::stack_overflow(cx));
            }
            // The window is this call's own, at the top of the register file:
            // the bound arguments go in before the others.
            let bound = cx.heap.internal(object).slots.len() - 2;
            let end = base + 1 + bound + argc;
            let result = if cx.heap.vm.reserve(end) {
                let heap = &mut *cx.heap;
                let payload = heap.objects.get(object.index()).payload;
                let slots = &heap.payloads.internals.get(payload).slots;
                let registers = &mut heap.vm.registers;
                registers.copy_within(base + 1..base + 1 + argc, base + 1 + bound);
                registers[base] = slots[1];
                registers[base + 1..base + 1 + bound].copy_from_slice(&slots[2..]);
                let target = slots[0];
                heap.vm.top = end as u32;
                call_from_rust(cx, target, base, bound + argc)
            } else {
                Err(error::stack_overflow(cx))
            };
            cx.heap.vm.leave_native();
            result
        }
        ObjectKind::Proxy => {
            let args = cx.heap.vm.registers[base + 1..base + 1 + argc].to_vec();
            super::proxy::call(cx, object, this, &args)
        }
        // Test262's `IsHTMLDDA` returns `null`.
        _ if super::ops::is_html_dda(cx.heap, function) => Ok(Value::NULL),
        _ => Err(not_a_function(cx, function)),
    }
}

#[cold]
#[inline(never)]
fn not_a_function(cx: &mut Cx<'_>, function: Value) -> Throw {
    error::not_callable(cx, function)
}

/// Constructs `function` with `argc` arguments from `registers[base + 1]`
/// (register `base` is free for the receiver) and `new_target`;
/// [`super::construct`] put them there.
pub(super) fn construct_from_rust(
    cx: &mut Cx<'_>,
    function: Value,
    base: usize,
    argc: usize,
    new_target: Value,
) -> Result<Value, Throw> {
    match callee(cx.heap, function) {
        Callee::Bytecode(object, bytecode) => {
            let unit_id = cx.heap.bytecode_unit(bytecode);
            let unit = cx.unit(unit_id);
            if !unit.has(flags::CONSTRUCTOR) {
                return Err(error::not_a_constructor(cx, function));
            }
            let receiver = if unit.has(flags::DERIVED) {
                Value::UNDEFINED
            } else {
                let prototype = super::object::prototype_from_constructor(
                    cx,
                    new_target,
                    Intrinsic::ObjectPrototype,
                )?;
                alloc_receiver(cx, Value::object(prototype), u32::from(unit.this_slots))?
            };
            cx.heap.vm.registers[base] = receiver;
            let frame = Frame {
                unit: unit_id,
                function: object,
                bytecode,
                base: base as u32,
                return_pc: cx.site_pc,
                return_dst: 0,
                argc: argc as u32,
                flags: frame_flags::ENTRY | frame_flags::CONSTRUCT,
            };
            if !cx.heap.vm.enter_native() {
                return Err(error::stack_overflow(cx));
            }
            let result = enter(cx, &unit, frame).and_then(|()| {
                write_new_target(cx, base, &unit, new_target);
                // As in `call_from_rust`.
                drop(unit);
                run(cx)
            });
            cx.heap.vm.leave_native();
            result
        }
        Callee::Native(native) if native.is_constructor() => native_from_rust(
            cx,
            native,
            CallSite {
                this: base,
                args: base + 1,
                argc,
                construct: true,
                function,
                new_target,
            },
        ),
        Callee::Native(_) => Err(error::not_a_constructor(cx, function)),
        Callee::Foreign(realm) => {
            foreign_from_rust(cx, realm, function, base, argc, Some(new_target))
        }
        Callee::NotCallable => construct_exotic(cx, function, base, argc, new_target),
    }
}

/// [`construct_from_rust`] for a bound function or a proxy.
#[inline(never)]
fn construct_exotic(
    cx: &mut Cx<'_>,
    function: Value,
    base: usize,
    argc: usize,
    new_target: Value,
) -> Result<Value, Throw> {
    let Some(object) = function.as_object().filter(|&object| {
        cx.heap
            .header(object)
            .has(crate::heap::object::flags::CONSTRUCTOR)
    }) else {
        return Err(error::construct_error(cx, function));
    };
    let args = cx.heap.vm.registers[base + 1..base + 1 + argc].to_vec();
    match cx.heap.object_kind(object) {
        ObjectKind::BoundFunction => {
            if !cx.heap.vm.enter_native() {
                return Err(error::stack_overflow(cx));
            }
            let internal = cx.heap.internal(object);
            let target = internal.slots[0];
            let mut all = internal.slots[2..].to_vec();
            all.extend_from_slice(&args);
            let new_target = if new_target == function {
                target
            } else {
                new_target
            };
            let result = super::construct(cx, target, &all, new_target);
            cx.heap.vm.leave_native();
            result
        }
        ObjectKind::Proxy => super::proxy::construct(cx, object, &args, new_target),
        _ => Err(error::construct_error(cx, function)),
    }
}

/// A `kind` error whose message names the key in an instruction's `imm`.
#[cold]
#[inline(never)]
fn key_error(cx: &mut Cx<'_>, kind: ErrorKind, insn: Insn, before: &str, after: &str) -> Throw {
    let mut message = error::atom_message(cx.heap, before, insn.key(), after);
    // A binding whose name was stripped (`-s`, no direct eval) is QuickJS's
    // `JS_ATOM_NULL` in `JS_ThrowReferenceErrorUninitialized`.
    if message.len() == before.len() + after.len() && after == " is not initialized" {
        message = format!("{before}lexical variable{after}")
            .encode_utf16()
            .collect();
    }
    error::throw_units(cx, kind, &message)
}

/// An assignment to `key`, which is a `const` or a private name that takes
/// none.
#[cold]
#[inline(never)]
pub(super) fn constant(cx: &mut Cx<'_>, key: PropertyKey) -> Throw {
    if !wording::browser(cx) {
        let message = error::atom_message(cx.heap, "'", key, "' is read-only");
        return error::throw_units(cx, ErrorKind::Type, &message);
    }
    error::worded(cx, "", |cx| {
        let name = property::key_text(cx.heap, key);
        if name.starts_with('#') {
            format!("Private method '{name}' is not writable")
        } else {
            "Assignment to constant variable.".into()
        }
    })
}

/// [`key_error`] of a script's declaration prologue: QuickJS checks the
/// declarations before the script's frame exists.
#[cold]
#[inline(never)]
fn prologue_error(
    cx: &mut Cx<'_>,
    kind: ErrorKind,
    insn: Insn,
    before: &str,
    after: &str,
) -> Throw {
    let message = error::atom_message(cx.heap, before, insn.key(), after);
    error::throw_prologue(cx, kind, &String::from_utf16_lossy(&message))
}

/// A new cell holding `value`.
#[inline(never)]
fn new_cell(cx: &mut Cx<'_>, value: Value) -> Result<Value, Throw> {
    let cell = cx
        .heap
        .alloc_cell(value)
        .map_err(|error| error::heap_error(cx, error))?;
    Ok(Value::object(cell.object()))
}

/// `NewSpill`: a scope whose slots hold the locals past the window, all
/// `undefined` as a frame's locals start.
#[inline(never)]
fn new_spill(cx: &mut Cx<'_>, slots: u32) -> Result<Value, Throw> {
    let spill = cx
        .heap
        .alloc_scope(None, slots)
        .map_err(|error| error::heap_error(cx, error))?;
    for slot in 0..slots {
        cx.heap.scope_set(spill, 0, slot, Value::UNDEFINED);
    }
    Ok(Value::object(spill.object()))
}

#[inline]
fn cell(value: Value) -> ScopeId {
    ScopeId(value.as_object().expect("a cell").index())
}

/// Where the captures of `function` start in the value heap.
#[inline(always)]
fn captures_of(
    objects: &Arena<ObjectHeader>,
    functions: &Arena<FunctionRecord>,
    function: ObjectId,
) -> u32 {
    let function = objects.get(function.index());
    debug_assert_eq!(function.kind, ObjectKind::Function);
    let captures = functions.get(function.payload).captures;
    assert_ne!(captures, NONE, "a closure with captures");
    captures
}

/// `MakeClosure`: a function over child `index` of the running unit, with the
/// cells its capture list names, and a `prototype` object for a constructor.
#[inline(never)]
fn make_closure(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    index: u32,
) -> Result<Value, Throw> {
    let child = cx.heap.bytecode_child(frame.bytecode, index);
    // Not `unit.children`'s, which a stub's code can have replaced.
    let child_unit = cx.unit(cx.heap.bytecode_unit(child));
    let mark = cx.heap.roots().mark();
    let result = (|| {
        let scope = if child_unit.captures.is_empty() {
            None
        } else {
            let count = child_unit.captures.len() as u32;
            let scope = cx
                .heap
                .alloc_scope(None, count)
                .map_err(|error| error::heap_error(cx, error))?;
            for (slot, capture) in child_unit.captures.iter().enumerate() {
                let value = super::environment::captured(cx, frame, unit, *capture);
                cx.heap.scope_set(scope, 0, slot as u32, value);
            }
            cx.heap.roots().push(Value::object(scope.object()));
            Some(scope)
        };
        closure_function(cx, child, &child_unit, scope).map(Value::object)
    })();
    cx.heap.roots().truncate(mark);
    result
}

/// The `[[Prototype]]` of a closure of `unit` and the index of its kind in
/// the closure shape caches.
fn closure_kind(unit: &CodeUnit) -> (Intrinsic, usize) {
    match (unit.has(flags::GENERATOR), unit.has(flags::ASYNC)) {
        (false, false) if unit.has(flags::PROTOTYPE) => (Intrinsic::FunctionPrototype, 1),
        (false, false) => (Intrinsic::FunctionPrototype, 0),
        (false, true) => (Intrinsic::AsyncFunctionPrototype, 2),
        (true, false) => (Intrinsic::GeneratorFunctionPrototype, 3),
        (true, true) => (Intrinsic::AsyncGeneratorFunctionPrototype, 4),
    }
}

/// The function object of a closure over `scope` for bytecode record
/// `child` of unit `child_unit`; rooted. Its `length`, `name` and
/// `prototype` are pending: the shape has their keys and attributes, the
/// values come with [`materialize_closure`] when an own-property operation
/// first needs one.
fn closure_function(
    cx: &mut Cx<'_>,
    child: BytecodeId,
    child_unit: &CodeUnit,
    scope: Option<ScopeId>,
) -> Result<ObjectId, Throw> {
    let (prototype, cache) = closure_kind(child_unit);
    let function_prototype = cx.realm.intrinsic(prototype);
    let constructor = if child_unit.has(flags::CONSTRUCTOR) {
        crate::heap::object::flags::CONSTRUCTOR
    } else {
        0
    };
    if let Some(function) = cx
        .heap
        .alloc_shaped_closure(function_prototype, cache, scope, child, constructor)
        .map_err(|error| error::heap_error(cx, error))?
    {
        cx.heap.roots().push(Value::object(function));
        return Ok(function);
    }
    let function = cx
        .heap
        .alloc_closure(Some(function_prototype), scope, child)
        .map_err(|error| error::heap_error(cx, error))?;
    cx.heap.roots().push(Value::object(function));
    if child_unit.has(flags::CONSTRUCTOR) {
        cx.heap
            .set_object_flag(function, crate::heap::object::flags::CONSTRUCTOR);
    }
    pend(cx, function, cache, child_unit.has(flags::PROTOTYPE))?;
    Ok(function)
}

/// Makes a new function without properties a pending closure of the kind
/// `cache`.
fn pend(cx: &mut Cx<'_>, function: ObjectId, cache: usize, prototype: bool) -> Result<(), Throw> {
    let names = cx.realm.names;
    let data = PropertyFlags::data(false, false, true);
    let entries = [
        (Names::key(names.length), data),
        (Names::key(names.name), data),
        (
            Names::key(names.prototype),
            PropertyFlags::data(true, false, false),
        ),
    ];
    let count = if prototype { 3 } else { 2 };
    let shape = cx
        .heap
        .pending_closure_shape(function, &entries[..count])
        .map_err(|error| error::heap_error(cx, error))?;
    cx.heap.pending_closure_shapes[cache] = Some(shape);
    Ok(())
}

/// How many arguments a call of `callee` can notice, if its code says so.
pub(crate) fn arguments_read(cx: &Cx<'_>, callee: Value) -> Option<usize> {
    let function = callee.as_object()?;
    if cx.heap.object_kind(function) != ObjectKind::Function {
        return None;
    }
    let unit = cx.unit(cx.heap.bytecode_unit(cx.heap.function_bytecode(function)?));
    (!unit.has(flags::ARGUMENTS)).then_some(usize::from(unit.parameter_count))
}

/// The resolving function `native` of `promise`, for its turn `turn`; rooted.
/// It has a pending `length` and `name` as a closure has.
pub(crate) fn over_promise(
    cx: &mut Cx<'_>,
    native: Native,
    promise: ObjectId,
    turn: u32,
) -> Result<ObjectId, Throw> {
    debug_assert!(native.js_name().is_empty());
    const KIND: usize = 0;
    let prototype = cx.realm.intrinsic(Intrinsic::FunctionPrototype);
    let record = FunctionRecord {
        scope: promise.0,
        captures: turn,
        bytecode: NONE,
        native: native.index(),
        home_object: NONE,
        fields: NONE,
        realm: cx.heap.realm,
    };
    if let Some(function) = cx
        .heap
        .alloc_shaped_function(prototype, KIND, record, 0)
        .map_err(|error| error::heap_error(cx, error))?
    {
        cx.heap.roots().push(Value::object(function));
        return Ok(function);
    }
    let function = cx
        .heap
        .alloc_function_with(Some(prototype), None, 0)
        .map_err(|error| error::heap_error(cx, error))?;
    *cx.heap.function_record_mut(function) = record;
    cx.heap.roots().push(Value::object(function));
    pend(cx, function, KIND, false)?;
    Ok(function)
}

/// Another closure, over nothing, of the bytecode `function` is one of. It
/// is the caller's to root.
pub(crate) fn closure_again(cx: &mut Cx<'_>, function: ObjectId) -> Result<ObjectId, Throw> {
    let bytecode = cx
        .heap
        .function_bytecode(function)
        .expect("a bytecode function");
    let unit = cx.unit(cx.heap.bytecode_unit(bytecode));
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(function));
    let closure = closure_function(cx, bytecode, &unit, None);
    cx.heap.roots().truncate(mark);
    closure
}

/// The `length` and `name` a pending closure will have.
pub(crate) fn pending_length_and_name(cx: &Cx<'_>, function: ObjectId) -> Option<[Value; 2]> {
    if !cx.heap.is_pending_closure(function) {
        return None;
    }
    let Some(bytecode) = cx.heap.function_bytecode(function) else {
        return Some(native_length_and_name(cx.heap, &cx.realm.names, function));
    };
    let unit = cx.unit(cx.heap.bytecode_unit(bytecode));
    let name = unit.name_atom.unwrap_or(cx.realm.names.empty);
    Some([Value::int32(i32::from(unit.length)), Value::string(name)])
}

/// The same of a pending native function, which has no name.
pub(crate) fn native_length_and_name(
    heap: &crate::Heap,
    names: &Names,
    function: ObjectId,
) -> [Value; 2] {
    let native = Native::from_index(heap.function_record(function).native);
    let length = native.expect("a native function").length();
    [Value::int32(length as i32), Value::string(names.empty)]
}

/// Gives a pending closure the values of its `length`, `name` and
/// `prototype` (a new object, unless `prototype` supplies the value a write
/// stores) and the closure shape of its kind. No JavaScript runs, so the
/// laziness is unobservable.
#[cold]
#[inline(never)]
pub(crate) fn materialize_closure(
    cx: &mut Cx<'_>,
    function: ObjectId,
    prototype: Option<Value>,
) -> Result<(), Throw> {
    let Some(bytecode) = cx.heap.function_bytecode(function) else {
        let values = native_length_and_name(cx.heap, &cx.realm.names, function);
        return unpend(cx, function, 0, &values);
    };
    let unit = cx.unit(cx.heap.bytecode_unit(bytecode));
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(Value::object(function));
    if let Some(prototype) = prototype {
        cx.heap.roots().push(prototype);
    }
    let realm = cx.heap.function_record(function).realm;
    let result = cx.in_realm(realm, |cx| {
        closure_properties(cx, function, &unit, prototype)
    });
    cx.heap.roots().truncate(mark);
    result
}

fn closure_properties(
    cx: &mut Cx<'_>,
    function: ObjectId,
    unit: &CodeUnit,
    prototype: Option<Value>,
) -> Result<(), Throw> {
    let generator = unit.has(flags::GENERATOR);
    let asynchronous = unit.has(flags::ASYNC);
    let (_, cache) = closure_kind(unit);
    let names = cx.realm.names;
    let name = Value::string(unit.name_atom.unwrap_or(names.empty));
    let length = Value::int32(i32::from(unit.length));
    // The `prototype` object, created before the slots so the function stays
    // pending, a consistent state, at the safepoint.
    let instance = match prototype {
        _ if !unit.has(flags::PROTOTYPE) => None,
        Some(prototype) => Some(prototype),
        None => {
            let object_prototype = cx.realm.intrinsic(match (generator, asynchronous) {
                (true, false) => Intrinsic::GeneratorPrototype,
                (true, true) => Intrinsic::AsyncGeneratorPrototype,
                _ => Intrinsic::ObjectPrototype,
            });
            let heap = &mut *cx.heap;
            let instance = heap
                .alloc_object(ObjectKind::Ordinary, Some(object_prototype), 1)
                .and_then(|instance| {
                    if !generator {
                        heap.add_property(
                            instance,
                            Names::key(names.constructor),
                            PropertyFlags::data(true, false, true),
                            Value::object(function),
                        )?;
                    }
                    Ok(instance)
                })
                .map_err(|error| error::heap_error(cx, error))?;
            // Rooted like the function: the slots and the shape's slow path
            // allocate.
            cx.heap.roots().push(Value::object(instance));
            Some(Value::object(instance))
        }
    };
    let values = [length, name, instance.unwrap_or(Value::UNDEFINED)];
    let count = if instance.is_some() { 3 } else { 2 };
    unpend(cx, function, cache, &values[..count])
}

/// Gives a pending closure of the kind `cache` its values.
fn unpend(
    cx: &mut Cx<'_>,
    function: ObjectId,
    cache: usize,
    values: &[Value],
) -> Result<(), Throw> {
    let prototype = cx.heap.prototype_of(function);
    let cached = cx.heap.closure_shapes[cache]
        .filter(|&shape| cx.heap.prototype_of_shape(shape) == prototype);
    let shape = cx
        .heap
        .unpend_closure(function, cached, values)
        .map_err(|error| error::heap_error(cx, error))?;
    cx.heap.closure_shapes[cache] = Some(shape);
    Ok(())
}

/// A closure for child `index` of `root`'s unit whose captures are all of
/// `root`'s own (a module's hoisted function declarations, created while
/// linking).
pub(crate) fn closure_over_captures(
    cx: &mut Cx<'_>,
    root: ObjectId,
    index: u32,
) -> Result<ObjectId, Throw> {
    let bytecode = cx
        .heap
        .function_bytecode(root)
        .expect("a bytecode function");
    let child = cx.heap.bytecode_child(bytecode, index);
    let child_unit = cx.unit(cx.heap.bytecode_unit(child));
    let mark = cx.heap.roots().mark();
    let result = (|| {
        let scope = if child_unit.captures.is_empty() {
            None
        } else {
            let count = child_unit.captures.len() as u32;
            let scope = cx
                .heap
                .alloc_scope(None, count)
                .map_err(|error| error::heap_error(cx, error))?;
            let captures = cx.heap.function_scope(root);
            for (slot, capture) in child_unit.captures.iter().enumerate() {
                let value = match (*capture, captures) {
                    (Capture::Outer(outer), Some(captures)) => {
                        cx.heap.scope_get(captures, 0, u32::from(outer))
                    }
                    (Capture::None, _) => Value::UNDEFINED,
                    _ => {
                        return Err(error::throw(
                            cx,
                            ErrorKind::Internal,
                            "a hoisted function captures a local",
                        ));
                    }
                };
                cx.heap.scope_set(scope, 0, slot as u32, value);
            }
            cx.heap.roots().push(Value::object(scope.object()));
            Some(scope)
        };
        closure_function(cx, child, &child_unit, scope)
    })();
    cx.heap.roots().truncate(mark);
    result
}

/// `New`'s receiver: an ordinary object inheriting from the constructor's
/// `prototype`, sized by the site's learned slot count. A hit is a shape
/// compare on the constructor and a load of its `prototype` slot, read live; a
/// miss looks it up and refills the entry with the constructor's static
/// `this.x =` count.
#[inline]
fn construct_receiver(
    cx: &mut Cx<'_>,
    constructor: ObjectId,
    new_target: Value,
    this_slots: u16,
    site: Option<usize>,
) -> Result<Value, Throw> {
    let Some(site) = site else {
        if new_target != Value::object(constructor) {
            let prototype = super::object::prototype_from_constructor(
                cx,
                new_target,
                Intrinsic::ObjectPrototype,
            )?;
            return alloc_receiver(cx, Value::object(prototype), u32::from(this_slots));
        }
        let names = cx.realm.names;
        let prototype = property::get_value(cx, constructor, Names::key(names.prototype))?;
        return alloc_receiver(cx, prototype, u32::from(this_slots));
    };
    let entry = cx.heap.ics.entries[site];
    let heap = &*cx.heap;
    let shape = heap.shape_of(constructor).index();
    let (prototype, slots) = if shape == entry.w0 {
        let prototype = heap.get_slot(constructor, entry.w1);
        cx.heap.ics.count_hit(IcKind::Construct);
        (prototype, entry.w2)
    } else {
        let names = cx.realm.names;
        let key = Names::key(names.prototype);
        let slots = u32::from(this_slots);
        // A pending constructor's first `new` materializes it, so the entry
        // fills with the shape it keeps.
        super::object::materialize_for(cx, constructor, key)?;
        let heap = &*cx.heap;
        let shape = heap.shape_of(constructor).index();
        match heap.lookup_own(constructor, key) {
            Some((slot, property))
                if !property.has(PropertyFlags::ACCESSOR) && !heap.is_dictionary(constructor) =>
            {
                let prototype = heap.get_slot(constructor, slot);
                let fill = IcEntry {
                    w0: shape,
                    w1: slot,
                    w2: slots,
                    w3: NONE,
                };
                let filled = cx.heap.ics.record(site, fill);
                cx.heap.ics.count_miss(site, filled);
                (prototype, slots)
            }
            _ => {
                cx.heap.ics.count_miss(site, false);
                (property::get_value(cx, constructor, key)?, slots)
            }
        }
    };
    alloc_receiver(cx, prototype, slots)
}

/// An ordinary object inheriting from `prototype` (`%Object.prototype%`
/// when it is not an object) with room for `slots` properties.
fn alloc_receiver(cx: &mut Cx<'_>, prototype: Value, slots: u32) -> Result<Value, Throw> {
    let prototype = prototype
        .as_object()
        .unwrap_or_else(|| cx.realm.intrinsic(Intrinsic::ObjectPrototype));
    cx.heap
        .alloc_object(
            ObjectKind::Ordinary,
            Some(prototype),
            slots.max(MIN_OPEN_SLOTS),
        )
        .map(Value::object)
        .map_err(|error| error::heap_error(cx, error))
}

/// The slots a constructed receiver or an empty literal reserves at least: such
/// objects usually gain properties after creation (a tree node's children), and
/// a transition into a free slot is a cache hit where a full range is a miss
/// and a copy (measured on Splay).
const MIN_OPEN_SLOTS: u32 = 4;

/// The most receiver slots a construct entry learns: an object past the
/// dictionary threshold leaves the transition tree anyway.
const MAX_LEARNED_SLOTS: u32 = 2 * crate::shape::DICTIONARY_THRESHOLD;

/// Constructor-size learning: when a constructor's frame returns to the `New`
/// that entered it, the site's entry keeps the larger of its slot count and the
/// slots the receiver grew to, so the next construction reserves what chained
/// constructors added.
#[inline(never)]
fn learn_receiver_size(cx: &mut Cx<'_>, done: &Frame) {
    if done.flags & frame_flags::ENTRY != 0 {
        return;
    }
    // A receiver that fits the slots every receiver gets teaches nothing:
    // checked first, so a constructor that stays small pays only this.
    let Some(receiver) = cx.heap.vm.registers[done.base as usize].as_object() else {
        return;
    };
    let width = cx.heap.shape(cx.heap.shape_of(receiver)).width;
    if width <= MIN_OPEN_SLOTS {
        return;
    }
    let caller = cx.heap.vm.frames.last().expect("a caller");
    let unit = cx.unit(caller.unit);
    let insn = unit.code[done.return_pc as usize - 1];
    if insn.op != Opcode::New {
        return;
    }
    let site = unit.active_ic_base() + insn.imm as usize;
    let mut entry = cx.heap.ics.entries[site];
    if !entry.is_filled() || cx.heap.is_dictionary(receiver) {
        return;
    }
    if width > entry.w2 {
        entry.w2 = width.min(MAX_LEARNED_SLOTS);
        cx.heap.ics.entries[site] = entry;
    }
}

/// `GetGlobal` and `GetGlobalOrUndefined` past the cache: a binding of the
/// global lexical environment first, then an own data property of the global
/// object; both fill the entry with the global generation and the holder. A
/// lexical binding in the TDZ throws and is not cached; anything else (an
/// accessor, a global found on `%Object.prototype%`) is read uncached.
#[inline(never)]
fn get_global(cx: &mut Cx<'_>, insn: Insn, site: usize) -> Result<Value, Throw> {
    let key = insn.key();
    let global = cx.realm.global();
    let lexical = cx.realm.intrinsic(Intrinsic::GlobalLexical);
    let heap = &*cx.heap;
    for holder in [lexical, global] {
        if let Some((slot, property)) = heap.lookup_own(holder, key)
            && !property.has(PropertyFlags::ACCESSOR)
        {
            let value = heap.get_slot(holder, slot);
            if value.is_empty() {
                cx.heap.ics.count_miss(site, false);
                return Err(key_error(
                    cx,
                    ErrorKind::Reference,
                    insn,
                    "",
                    " is not initialized",
                ));
            }
            let entry = global_entry(heap, holder, slot, property);
            let filled = insn.site() != Some(GLOBAL_NO_SITE) && cx.heap.ics.record(site, entry);
            cx.heap.ics.count_miss(site, filled);
            return Ok(value);
        }
    }
    cx.heap.ics.count_miss(site, false);
    match property::lookup(cx.heap, &cx.realm.names, global, key) {
        property::Lookup::Hit(found) => property::value_of(cx, Some(found), Value::object(global)),
        property::Lookup::Exotic(holder) => {
            if super::object::has_property(cx, holder, key)? {
                super::object::get(cx, holder, key, Value::object(global))
            } else if insn.op == Opcode::GetGlobalOrUndefined {
                Ok(Value::UNDEFINED)
            } else {
                Err(key_error(
                    cx,
                    ErrorKind::Reference,
                    insn,
                    "'",
                    "' is not defined",
                ))
            }
        }
        property::Lookup::Miss if insn.op == Opcode::GetGlobalOrUndefined => Ok(Value::UNDEFINED),
        property::Lookup::Miss => Err(key_error(
            cx,
            ErrorKind::Reference,
            insn,
            "'",
            "' is not defined",
        )),
    }
}

/// `SetGlobal` past the cache: a lexical binding first (its TDZ and
/// `const` checked), else the uncached write to the global object; then a
/// fill when the binding is writable data.
#[inline(never)]
fn set_global(
    cx: &mut Cx<'_>,
    insn: Insn,
    value: Value,
    strict: bool,
    site: usize,
) -> Result<(), Throw> {
    let key = insn.key();
    let global = cx.realm.global();
    let lexical = cx.realm.intrinsic(Intrinsic::GlobalLexical);
    if let Some((slot, property)) = cx.heap.lookup_own(lexical, key) {
        if cx.heap.get_slot(lexical, slot).is_empty() {
            cx.heap.ics.count_miss(site, false);
            return Err(key_error(
                cx,
                ErrorKind::Reference,
                insn,
                "",
                " is not initialized",
            ));
        }
        if !property.has(PropertyFlags::WRITABLE) {
            cx.heap.ics.count_miss(site, false);
            return Err(constant(cx, key));
        }
        cx.heap.set_slot(lexical, slot, value);
        let entry = global_entry(cx.heap, lexical, slot, property);
        let filled = insn.site() != Some(GLOBAL_NO_SITE) && cx.heap.ics.record(site, entry);
        cx.heap.ics.count_miss(site, filled);
        return Ok(());
    }
    // HasBinding: a proxy in the global object's prototype chain sees it in
    // sloppy code too.
    if !property::has(cx, global, key)? && strict {
        return Err(key_error(
            cx,
            ErrorKind::Reference,
            insn,
            "'",
            "' is not defined",
        ));
    }
    property::set_on(cx, global, key, value, strict)?;
    let heap = &mut *cx.heap;
    let filled = match heap.lookup_own(global, key) {
        Some((slot, property))
            if insn.site() != Some(GLOBAL_NO_SITE)
                && property.has(PropertyFlags::WRITABLE)
                && !property.has(PropertyFlags::ACCESSOR) =>
        {
            let entry = global_entry(heap, global, slot, property);
            heap.ics.record(site, entry)
        }
        _ => false,
    };
    heap.ics.count_miss(site, filled);
    Ok(())
}

/// A global entry: the generation, the slot's index in the value arena (a move
/// of the slots changes the generation), the flags and the holder (the global
/// object or the lexical environment).
fn global_entry(heap: &Heap, holder: ObjectId, slot: u32, property: PropertyFlags) -> IcEntry {
    IcEntry {
        w0: heap.global_generation,
        w1: heap.objects.get(holder.index()).slots_start + slot,
        w2: u32::from(property.bits()),
        w3: holder.index(),
    }
}

/// Initializes a script-level binding (`PutVarInit`): a lexical binding
/// leaving its TDZ, or a `var` or function on the global object.
#[inline(never)]
fn define_global(
    cx: &mut Cx<'_>,
    key: PropertyKey,
    value: Value,
    overwrite: bool,
    configurable: bool,
) -> Result<(), Throw> {
    let lexical = cx.realm.intrinsic(Intrinsic::GlobalLexical);
    // Only an initialization writes a lexical binding of the name; a `var`
    // that an Annex B or labelled function declared beside it stays the
    // global object's (QuickJS's closure variables of each kind).
    if overwrite && let Some((slot, _)) = cx.heap.lookup_own(lexical, key) {
        cx.heap.set_slot(lexical, slot, value);
        return Ok(());
    }
    let global = cx.realm.global();
    let heap = &mut *cx.heap;
    if let Some((slot, property)) = heap.lookup_own(global, key) {
        if overwrite {
            if property.has(PropertyFlags::ACCESSOR) || property.has(PropertyFlags::CONFIGURABLE) {
                // `CreateGlobalFunctionBinding` over a configurable property.
                let descriptor = super::object::Descriptor::data(value, true, true, configurable);
                super::object::define_property_or_throw(cx, global, key, &descriptor)?;
            } else {
                heap.set_slot(global, slot, value);
            }
        }
        return Ok(());
    }
    if !heap
        .header(global)
        .has(crate::heap::object::flags::EXTENSIBLE)
    {
        let message = format!(
            "cannot define variable '{}'",
            property::atom_text(heap, key)
        );
        return Err(error::type_error(cx, &message));
    }
    heap.add_property(
        global,
        key,
        PropertyFlags::data(true, true, configurable),
        value,
    )
    .map_err(|error| error::heap_error(cx, error))
}

/// `delete name` of a global: a lexical binding is not deletable.
#[inline(never)]
fn delete_global(cx: &mut Cx<'_>, key: PropertyKey) -> Result<Value, Throw> {
    let lexical = cx.realm.intrinsic(Intrinsic::GlobalLexical);
    if cx.heap.lookup_own(lexical, key).is_some() {
        return Ok(Value::FALSE);
    }
    let global = cx.realm.global();
    // HasBinding, which a proxy in the global's prototype chain sees.
    if !property::has(cx, global, key)? {
        return Ok(Value::TRUE);
    }
    property::delete(cx, Value::object(global), key, false).map(Value::bool)
}

/// The declaration forms and checks of a script's prologue.
#[inline(never)]
fn declare_global(cx: &mut Cx<'_>, insn: Insn) -> Result<(), Throw> {
    let key = insn.key();
    let lexical = cx.realm.intrinsic(Intrinsic::GlobalLexical);
    let global = cx.realm.global();
    match insn.op {
        Opcode::DeclareGlobal => {
            let configurable = insn.b & global_flags::EVAL != 0;
            define_global(cx, key, Value::UNDEFINED, false, configurable)
        }
        Opcode::DeclareGlobalLet | Opcode::DeclareGlobalConst => {
            // A name an Annex B function masked may be declared twice: the
            // first declaration's binding and kind stay, as in QuickJS.
            if cx.heap.lookup_own(lexical, key).is_some() {
                return Ok(());
            }
            let writable = insn.op == Opcode::DeclareGlobalLet;
            cx.heap
                .add_property(
                    lexical,
                    key,
                    PropertyFlags::data(writable, true, false),
                    Value::EMPTY,
                )
                .map_err(|error| error::heap_error(cx, error))
        }
        Opcode::CheckGlobalVar if insn.b & global_flags::LEXICAL_CONFLICT != 0 => {
            if cx.heap.lookup_own(lexical, key).is_some() {
                return Err(prologue_error(
                    cx,
                    ErrorKind::Syntax,
                    insn,
                    "redeclaration of '",
                    "'",
                ));
            }
            Ok(())
        }
        Opcode::CheckGlobalVar => {
            // CanDeclareGlobalFunction / CanDeclareGlobalVar (9.1.1.4.16-17).
            let declarable = match cx.heap.lookup_own(global, key) {
                None => cx
                    .heap
                    .header(global)
                    .has(crate::heap::object::flags::EXTENSIBLE),
                Some(_) if insn.b & global_flags::FUNCTION == 0 => true,
                Some((_, property)) => {
                    property.has(PropertyFlags::CONFIGURABLE)
                        || (!property.has(PropertyFlags::ACCESSOR)
                            && property.has(PropertyFlags::WRITABLE)
                            && property.has(PropertyFlags::ENUMERABLE))
                }
            };
            if !declarable {
                return Err(prologue_error(
                    cx,
                    ErrorKind::Type,
                    insn,
                    "cannot define variable '",
                    "'",
                ));
            }
            Ok(())
        }
        _ => {
            let restricted = cx.heap.lookup_own(lexical, key).is_some()
                || cx
                    .heap
                    .lookup_own(global, key)
                    .is_some_and(|(_, property)| !property.has(PropertyFlags::CONFIGURABLE));
            if restricted {
                return Err(prologue_error(
                    cx,
                    ErrorKind::Syntax,
                    insn,
                    "redeclaration of '",
                    "'",
                ));
            }
            Ok(())
        }
    }
}

/// The cache site of a global form, in `b | c << 8`.
#[inline(always)]
fn global_site(insn: Insn) -> usize {
    insn.b as usize | (insn.c as usize) << 8
}

/// The running frame's registers. The register file keeps [`SPAN`] values
/// reserved past `top`, so the window can be taken at any frame's base.
type Window = [Value; SPAN];

#[inline(always)]
fn window(registers: &mut [Value], base: usize) -> &mut Window {
    (&mut registers[base..base + SPAN])
        .try_into()
        .expect("a reserved window")
}

/// Runs the top frame from its start until the entry frame returns.
fn run(cx: &mut Cx<'_>) -> Result<Value, Throw> {
    let caller = core::mem::take(&mut cx.site_pc);
    let result = run_at(cx, 0);
    cx.site_pc = caller;
    result
}

/// Unit `id` for the loop, when it or the unit the loop leaves is dynamic:
/// `held` keeps a dynamic one alive while it runs and lets go of the last.
#[cold]
#[inline(never)]
fn switch_unit<'h>(
    code: &'h CodeStore,
    heap: &Heap,
    held: &'h mut Option<Rc<CodeUnit>>,
    id: CodeUnitId,
) -> &'h CodeUnit {
    if !id.is_dynamic() {
        *held = None;
        return code.get(id);
    }
    held.insert(heap.code.get(id))
}

/// Transfer an already resolved dynamic callee without looking it up again.
/// Keep reference-count cleanup off the static call's entry path.
#[cold]
#[inline(never)]
fn hold_dynamic_unit(held: &mut Option<Rc<CodeUnit>>, next: Rc<CodeUnit>) -> &CodeUnit {
    held.insert(next)
}

#[cold]
#[inline(never)]
fn clear_dynamic_unit(held: &mut Option<Rc<CodeUnit>>) {
    *held = None;
}

/// Starts a resumed entry frame by throwing `thrown` at the instruction before
/// `pc`: its handler takes it, or the frame is popped and the throw returned.
pub(super) fn run_throwing(cx: &mut Cx<'_>, pc: usize, thrown: Value) -> Result<Value, Throw> {
    let frame = *cx.heap.vm.frames.last().expect("an entry frame");
    let unit = cx.unit(frame.unit);
    let at = pc.saturating_sub(1);
    if let Some(handler) = unit
        .handlers()
        .iter()
        .find(|handler| handler.start as usize <= at && at < handler.end as usize)
        .filter(|_| error::catchable(cx))
    {
        cx.heap.vm.registers[frame.base as usize + handler.register as usize] = thrown;
        return run_at(cx, handler.target as usize);
    }
    cx.heap.vm.frames.pop();
    Err(Throw(thrown))
}

/// Completion of a call from the loop. A successful bytecode entry updates
/// the caller's local Frame in place and carries only the resolved code owner.
enum Called<'a> {
    Entered(UnitRef<'a>),
    Value(Value),
    Threw(Throw),
    Exit(Result<Value, Throw>),
    Resume(Resume),
}

/// The uncommon entry logic. Ordinary static bytecode calls enter directly;
/// construction and tail-call kinds remain compile-time constants here.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn invoke<'a, const CONSTRUCT: bool, const TAIL: bool>(
    cx: &mut Cx<'a>,
    frame: &mut Frame,
    caller: &CodeUnit,
    mut function: Value,
    mut target: Callee,
    mut window: usize,
    mut this: Value,
    mut argc: usize,
    pc: usize,
    dst: u8,
    site: Option<usize>,
) -> Called<'a> {
    let base = frame.base as usize;
    let mut via = 0;
    if let Callee::Native(Native::FunctionCall | Native::FunctionApply) = target
        && !CONSTRUCT
    {
        let outer = core::mem::replace(&mut cx.site_pc, pc as u32);
        let rewritten = rewrite_call(cx, base, window, function, this, argc);
        cx.site_pc = outer;
        match rewritten {
            Ok(rewritten) => (target, function, window, this, argc, via) = rewritten,
            Err(throw) => return Called::Threw(throw),
        }
    }
    if !CONSTRUCT
        && let Callee::Native(native) = target
        && native.walks()
        && cx.heap.vm.via.calls.is_empty()
        && let Some(called) = walk::start(
            cx,
            frame_end(frame, caller),
            native,
            function,
            base + window,
            this,
            argc,
            pc,
            (base + dst as usize) as u32,
            TAIL,
        )
    {
        return called;
    }
    if !CONSTRUCT && matches!(target, Callee::NotCallable) && cx.heap.vm.via.calls.is_empty() {
        match rewrite_bound(cx, base + window, function, argc) {
            Ok(Some(bound)) => (target, function, this, argc) = bound,
            Ok(None) => {}
            Err(throw) => return Called::Threw(throw),
        }
    }
    match target {
        Callee::Bytecode(object, bytecode) => {
            let unit_id = cx.heap.bytecode_unit(bytecode);
            let mut flags = via;
            if CONSTRUCT {
                flags |= frame_flags::CONSTRUCT;
            }
            if TAIL {
                flags |= frame_flags::TAIL;
            }
            let next_frame = Frame {
                unit: unit_id,
                function: object,
                bytecode,
                base: (base + window) as u32,
                return_pc: pc as u32,
                return_dst: (base + dst as usize) as u32,
                argc: argc as u32,
                flags,
            };
            let next = cx.unit(unit_id);
            match enter_callee::<CONSTRUCT, TAIL>(cx, &next, &next_frame, function, this, site) {
                Entry::Entered => {
                    *frame = next_frame;
                    Called::Entered(next)
                }
                Entry::Threw(throw) | Entry::Failed(Err(throw)) => Called::Threw(throw),
                Entry::Failed(Ok(value)) => Called::Value(value),
            }
        }
        other => {
            let outer = core::mem::replace(&mut cx.site_pc, pc as u32);
            let result = call_other(
                cx,
                other,
                function,
                base + window,
                this,
                argc,
                CONSTRUCT,
                pc - 1,
            );
            cx.site_pc = outer;
            complete_call(cx, frame_end(frame, caller), result, TAIL)
        }
    }
}

/// Native/exotic completion is shared out of line; bytecode entries never
/// need this restoration or the tail-call return rules.
#[inline(never)]
fn complete_call<'a>(
    cx: &mut Cx<'_>,
    end: u32,
    result: Result<Value, Throw>,
    tail: bool,
) -> Called<'a> {
    cx.heap.vm.top = end;
    match result {
        Ok(value) if tail => match finish_return(cx, value) {
            Ok(Returned::Exit(value)) => Called::Exit(value),
            Ok(Returned::Resume(pc)) => Called::Resume(pc),
            Err(throw) => Called::Threw(throw),
        },
        Ok(value) => Called::Value(value),
        Err(throw) => Called::Threw(throw),
    }
}

/// Tail calls, construction and spread stay out of the ordinary call's loop
/// arm. A spread expands before resolving the callee, preserving error order.
#[inline(never)]
fn special_call<'a>(
    cx: &mut Cx<'a>,
    frame: &mut Frame,
    unit: &CodeUnit,
    insn: Insn,
    pc: usize,
) -> Called<'a> {
    let base = frame.base as usize;
    let b = insn.b as usize;
    match insn.op {
        Opcode::New | Opcode::NewSpread => {
            let function = cx.heap.vm.registers[base + b];
            let (argc, site) = if insn.op == Opcode::NewSpread {
                let argc = match spread_at(cx, base + b + 1, pc) {
                    Ok(count) => count,
                    Err(throw) => return Called::Threw(throw),
                };
                (argc, None)
            } else {
                (
                    insn.c as usize,
                    Some(unit.active_ic_base() + insn.imm as usize),
                )
            };
            invoke::<true, false>(
                cx,
                frame,
                unit,
                function,
                callee(cx.heap, function),
                b + 1,
                Value::UNDEFINED,
                argc,
                pc,
                insn.a,
                site,
            )
        }
        Opcode::CallSpread => {
            let function = cx.heap.vm.registers[base + b];
            let this = cx.heap.vm.registers[base + b + 1];
            let argc = match spread_at(cx, base + b + 1, pc) {
                Ok(count) => count,
                Err(throw) => return Called::Threw(throw),
            };
            invoke::<false, false>(
                cx,
                frame,
                unit,
                function,
                callee(cx.heap, function),
                b + 1,
                this,
                argc,
                pc,
                insn.a,
                None,
            )
        }
        Opcode::TailCall | Opcode::TailCallMethod => {
            let method = insn.op == Opcode::TailCallMethod;
            let at = b + usize::from(method);
            let function = cx.heap.vm.registers[base + at];
            let this = if method {
                cx.heap.vm.registers[base + b]
            } else {
                Value::UNDEFINED
            };
            invoke::<false, true>(
                cx,
                frame,
                unit,
                function,
                callee(cx.heap, function),
                at,
                this,
                insn.c as usize,
                pc,
                insn.a,
                None,
            )
        }
        _ => unreachable!("a special call"),
    }
}

/// Read the published frame without keeping a second full activation live.
#[inline(always)]
fn top_frame(frames: &[Frame]) -> Frame {
    *frames.last().expect("a frame")
}

/// Runs a slow path of the instruction before `pc`, so that a frame it
/// enters from Rust records where its caller is ([`Cx::site_pc`]). The
/// wrappers below are what `run_at` calls for the slow paths that commonly
/// run user code: a `pc` passed there costs the loop some bytes each, so the
/// others stay as they are and their caller's line has no position unless
/// the throw unwinds through it.
#[inline(always)]
fn at<'a, T>(cx: &mut Cx<'a>, pc: usize, path: impl FnOnce(&mut Cx<'a>) -> T) -> T {
    let outer = core::mem::replace(&mut cx.site_pc, pc as u32);
    let result = path(cx);
    cx.site_pc = outer;
    result
}

#[inline(never)]
fn add_at(cx: &mut Cx<'_>, x: Value, y: Value, pc: usize) -> Result<Value, Throw> {
    at(cx, pc, |cx| ops::add(cx, x, y))
}

#[inline(never)]
fn instance_of_at(cx: &mut Cx<'_>, x: Value, y: Value, pc: usize) -> Result<Value, Throw> {
    at(cx, pc, |cx| ops::instance_of(cx, x, y).map(Value::bool))
}

#[inline(never)]
fn typed_get(internals: &Arena<Internal>, internal: u32, index: u32) -> Option<Value> {
    typed::fast_get(internals, internal, index)
}

#[inline(never)]
fn typed_set(internals: &mut Arena<Internal>, internal: u32, index: u32, value: Value) -> bool {
    typed::fast_set(internals, internal, index, value)
}

#[inline(never)]
fn get_elem_at(cx: &mut Cx<'_>, object: Value, key: Value, pc: usize) -> Result<Value, Throw> {
    at(cx, pc, |cx| property::get_computed(cx, object, key))
}

#[inline(never)]
fn rare_at(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    insn: Insn,
    pc: usize,
) -> Result<(), Throw> {
    at(cx, pc, |cx| rare_op(cx, frame, unit, insn))
}

#[inline(never)]
fn iter_at(cx: &mut Cx<'_>, frame: &Frame, insn: Insn, pc: usize) -> Result<(), Throw> {
    at(cx, pc, |cx| super::iter::iter_op(cx, frame, insn))
}

#[inline(never)]
fn class_at(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    insn: Insn,
    pc: usize,
) -> Result<(), Throw> {
    at(cx, pc, |cx| super::class::class_op(cx, frame, unit, insn))
}

#[inline(never)]
fn spread_at(cx: &mut Cx<'_>, at_register: usize, pc: usize) -> Result<usize, Throw> {
    at(cx, pc, |cx| arguments::spread(cx, at_register))
}

/// The instruction after the one a caller is at, as a frame entered from it
/// records it (`return_pc`): the pc itself, or ([`SITE`]) the inline-cache
/// site of a property access of `unit`, which the access knows without the
/// loop telling it.
pub(crate) fn resume_pc(unit: &CodeUnit, recorded: u32) -> Option<u32> {
    if recorded & SITE == 0 {
        return (recorded != 0).then_some(recorded);
    }
    let cache = ((recorded & !SITE) as usize).checked_sub(unit.active_ic_base())?;
    if cache >= usize::from(FIELD_NO_SITE) {
        return None;
    }
    let found = unit.code.iter().position(|insn| {
        matches!(insn.op, Opcode::GetField | Opcode::SetField) && usize::from(insn.c) == cache
    })?;
    Some(found as u32 + 1)
}

/// Marks a [`Cx::site_pc`] that is a cache site.
pub(crate) const SITE: u32 = 1 << 31;

/// Binding failures are cold; keep message setup outside dispatch.
#[cold]
#[inline(never)]
fn local_binding_error(cx: &mut Cx<'_>, insn: Insn) -> Throw {
    match insn.op {
        Opcode::CheckInit | Opcode::CheckCellInit => {
            key_error(cx, ErrorKind::Reference, insn, "", " is not initialized")
        }
        Opcode::ThrowConstAssign => constant(cx, insn.key()),
        _ => unreachable!("not a local binding error"),
    }
}

/// Runs the top frame from instruction `pc` until the entry frame returns.
///
/// `regs` is the running frame's window. It borrows the register file, so
/// every arm that calls into the heap copies its operands out first and
/// takes the window again afterwards (`set!`, `write!`, and the common tail).
pub(super) fn run_at(cx: &mut Cx<'_>, start: usize) -> Result<Value, Throw> {
    let entry = top_frame(&cx.heap.vm.frames);

    // The running unit: borrowed from the code store, or from `held`, which
    // keeps a dynamic unit alive while it runs.
    let mut held: Option<Rc<CodeUnit>> = None;
    let mut unit: &CodeUnit;
    macro_rules! set_unit {
        ($id:expr) => {{
            let id: CodeUnitId = $id;
            unit = if id.is_dynamic() | held.is_some() {
                switch_unit(cx.static_code, cx.heap, &mut held, id)
            } else {
                cx.static_code.get(id)
            };
        }};
    }
    set_unit!(entry.unit);
    let mut code: &[Insn] = &unit.code;
    let mut base = entry.base as usize;
    let mut ic_base = unit.active_ic_base();
    // Where the running function's captures start, once it has read one.
    let mut captures = NONE;
    let mut pc = start;

    macro_rules! window {
        () => {
            window(&mut cx.heap.vm.registers, base)
        };
    }
    let mut regs: &mut Window = window!();
    macro_rules! reg {
        ($register:expr) => {
            regs[$register as usize]
        };
    }
    // Frames remain published for GC and backtraces. Read their fields when
    // needed instead of keeping a second full activation live across dispatch.
    macro_rules! current_frame {
        () => {
            top_frame(&cx.heap.vm.frames)
        };
    }
    // Writes a value computed from the heap, then continues.
    macro_rules! set {
        ($label:lifetime, $register:expr, $value:expr) => {{
            let value: Value = $value;
            regs = window!();
            regs[$register as usize] = value;
            continue $label;
        }};
    }
    // Writes a slow path's result and continues, or evaluates to its throw.
    macro_rules! write {
        ($label:lifetime, $register:expr, $result:expr) => {
            match $result {
                Ok(value) => set!($label, $register, value),
                Err(throw) => Err(throw),
            }
        };
    }
    // Carry the operation from the opcode arm as a constant. A shared arm
    // first mapping Opcode to Arith leaves another hot jump-table dispatch.
    macro_rules! arith {
        ($label:lifetime, $insn:ident, $op:ident, $immediate:expr) => {{
            let $insn = *$insn;
            let x = reg!($insn.b);
            let y = if $immediate {
                Value::int32($insn.int())
            } else {
                reg!($insn.c)
            };
            if let Some(value) = arith_fast(Arith::$op, x, y) {
                reg!($insn.a) = value;
                continue $label;
            }
            write!($label, $insn.a, arith_slow(cx, $insn.op, x, y))
        }};
    }

    // Every taken conditional back-edge polls too. Conversions finish before
    // polling, and an interrupt is attributed to the original branch PC.
    macro_rules! branch {
        ($failure:lifetime, $target:expr) => {{
            let target: usize = $target;
            if target < pc {
                let poll = &mut cx.heap.vm.poll;
                *poll -= 1;
                if *poll == 0 {
                    if let Err(throw) = error::poll_interrupts(cx) {
                        break $failure Err(throw);
                    }
                    pc = target;
                    break $failure Ok(());
                }
            }
            pc = target;
        }};
    }

    // The cell of a capture of the running function.
    macro_rules! captured {
        ($index:expr) => {{
            if captures == NONE {
                captures = captures_of(
                    &cx.heap.objects,
                    &cx.heap.payloads.functions,
                    current_frame!().function,
                );
            }
            cell(cx.heap.values.get_at(captures + $index))
        }};
    }

    // Uncommon calls materialize the caller only for the helper's duration.
    macro_rules! called {
        ($dispatch:lifetime, $restore:lifetime, $insn:ident, $next_frame:ident => $result:expr) => {{
            match $result {
                Called::Entered(next) => {
                    unit = match next {
                        UnitRef::Static(next) => {
                            if held.is_some() {
                                clear_dynamic_unit(&mut held);
                            }
                            next
                        }
                        UnitRef::Dynamic(next) => hold_dynamic_unit(&mut held, next),
                    };
                    code = &unit.code;
                    base = $next_frame.base as usize;

                    ic_base = unit.active_ic_base();
                    captures = NONE;
                    pc = 0;
                    regs = window!();
                    continue $dispatch;
                }
                Called::Value(value) => set!($dispatch, $insn.a, value),
                Called::Threw(throw) => Err(throw),
                Called::Exit(value) => return value,
                Called::Resume(resume) => break $restore Returned::Resume(resume),
            }
        }};
    }

    'dispatch: loop {
        // Keep the dispatch descriptor borrowed; operand-heavy arms copy it
        // locally so their inputs can be decoded together.
        let insn = &code[pc];
        pc += 1;
        let returned = 'restore: {
            let outcome: Result<(), Throw> = 'op: {
                match insn.op {
                    Opcode::Nop => continue 'dispatch,

                    // ---- moves and constants ----
                    Opcode::Mov => {
                        reg!(insn.a) = reg!(insn.b);
                        continue 'dispatch;
                    }
                    Opcode::MovMov => {
                        reg!(insn.a) = reg!(insn.b);
                        reg!(insn.c) = reg!(insn.imm as u8);
                        pc += 1;
                        continue 'dispatch;
                    }
                    Opcode::Swap => {
                        regs.swap(insn.a as usize, insn.b as usize);
                        continue 'dispatch;
                    }
                    Opcode::LoadWide => {
                        let value = cx.heap.vm.registers[base + insn.imm as usize];
                        set!('dispatch, insn.a, value)
                    }
                    Opcode::StoreWide => {
                        let value = reg!(insn.a);
                        cx.heap.vm.registers[base + insn.imm as usize] = value;
                        regs = window!();
                        continue 'dispatch;
                    }
                    Opcode::LoadInt => {
                        reg!(insn.a) = Value::int32(insn.int());
                        continue 'dispatch;
                    }
                    Opcode::LoadConst => {
                        let bytecode = current_frame!().bytecode;
                        let constants = cx.heap.payloads.bytecode.get(bytecode.index());
                        debug_assert!(insn.imm < constants.constant_count);
                        reg!(insn.a) = cx.heap.values.get(constants.constants, insn.imm);
                        continue 'dispatch;
                    }
                    Opcode::LoadUndefined => {
                        reg!(insn.a) = Value::UNDEFINED;
                        continue 'dispatch;
                    }
                    Opcode::LoadNull => {
                        reg!(insn.a) = Value::NULL;
                        continue 'dispatch;
                    }
                    Opcode::LoadTrue => {
                        reg!(insn.a) = Value::TRUE;
                        continue 'dispatch;
                    }
                    Opcode::LoadFalse => {
                        reg!(insn.a) = Value::FALSE;
                        continue 'dispatch;
                    }
                    Opcode::LoadEmpty => {
                        reg!(insn.a) = Value::EMPTY;
                        continue 'dispatch;
                    }
                    Opcode::LoadFunction => {
                        reg!(insn.a) = Value::object(current_frame!().function);
                        continue 'dispatch;
                    }
                    Opcode::CheckInit => {
                        if !reg!(insn.a).is_empty() {
                            continue 'dispatch;
                        }
                        Err(local_binding_error(cx, unit.resolve(*insn)))
                    }
                    Opcode::ThrowConstAssign => Err(local_binding_error(cx, unit.resolve(*insn))),

                    // ---- unary operators ----
                    Opcode::Inc => {
                        let insn = *insn;
                        let x = reg!(insn.b);
                        if let Some(i) = x.as_int32()
                            && let Some(value) = i.checked_add(1)
                        {
                            reg!(insn.a) = Value::int32(value);
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, ops::unary(cx, Unary::Inc, x))
                    }
                    Opcode::IncGetElem => {
                        let insn = *insn;
                        let x = reg!(insn.b);
                        if let Some(i) = x.as_int32()
                            && let Some(value) = i.checked_add(1)
                        {
                            reg!(insn.a) = Value::int32(value);
                            if let Some(read) = code.get(pc).copied()
                                && read.op == Opcode::GetElem
                                && let (Some(object), Some(index)) =
                                    (reg!(read.b).as_object(), reg!(read.c).as_int32())
                                && index >= 0
                            {
                                let header = cx.heap.objects.get(object.index());
                                let elements = header.elements();
                                if (index as u32) < elements.len
                                    && (header.kind != ObjectKind::Array
                                        || (index as u32) < header.payload)
                                {
                                    let element = cx.heap.values.get(elements, index as u32);
                                    if !element.is_empty() {
                                        pc += 1;
                                        reg!(read.a) = element;
                                        continue 'dispatch;
                                    }
                                }
                            }
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, ops::unary(cx, Unary::Inc, x))
                    }
                    Opcode::Dec => {
                        let insn = *insn;
                        let x = reg!(insn.b);
                        if let Some(i) = x.as_int32()
                            && let Some(value) = i.checked_sub(1)
                        {
                            reg!(insn.a) = Value::int32(value);
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, ops::unary(cx, Unary::Dec, x))
                    }
                    Opcode::Neg | Opcode::Plus | Opcode::ToNumeric | Opcode::BitNot => {
                        let x = reg!(insn.b);
                        if let Some(value) = unary_fast(insn.op, x) {
                            reg!(insn.a) = value;
                            continue 'dispatch;
                        }
                        let op = match insn.op {
                            Opcode::Neg => Unary::Neg,
                            Opcode::Plus => Unary::Plus,
                            Opcode::ToNumeric => Unary::ToNumeric,
                            _ => Unary::BitNot,
                        };
                        write!('dispatch, insn.a, ops::unary(cx, op, x))
                    }
                    Opcode::Not => {
                        let x = reg!(insn.b);
                        if let Some(value) = x.as_bool() {
                            reg!(insn.a) = Value::bool(!value);
                            continue 'dispatch;
                        }
                        set!('dispatch, insn.a, Value::bool(!ops::to_boolean(cx.heap, x)))
                    }
                    Opcode::TypeOf => {
                        let x = reg!(insn.b);
                        set!('dispatch, insn.a, ops::type_of(cx, x))
                    }
                    // A primitive key converts without side effects: the base
                    // check of `ToPropertyKeyOf` is left to the read.
                    Opcode::ToPropertyKey | Opcode::ToPropertyKeyOf => {
                        let x = reg!(insn.b);
                        if x.is_int32() || x.as_string().is_some() || x.as_symbol().is_some() {
                            reg!(insn.a) = x;
                            continue 'dispatch;
                        }
                        let result = if insn.op == Opcode::ToPropertyKey {
                            ops::to_property_key(cx, x)
                        } else {
                            let base = reg!(insn.c);
                            to_property_key_of(cx, x, base)
                        };
                        write!('dispatch, insn.a, result.map(PropertyKey::to_value))
                    }
                    Opcode::IsUndefinedOrNull => {
                        let x = reg!(insn.b);
                        reg!(insn.a) = Value::bool(x.is_undefined() || x.is_null());
                        continue 'dispatch;
                    }

                    // ---- arithmetic ----
                    Opcode::AddSarGet
                    | Opcode::AddSarSet
                    | Opcode::SarGet
                    | Opcode::SarSet
                    | Opcode::AddGet
                    | Opcode::AddToInt
                    | Opcode::AddIToInt
                    | Opcode::LoadDiv => {
                        let ran = match code[pc - 1..].first_chunk() {
                            Some(group) => {
                                let objects = &cx.heap.objects;
                                let internals = &mut cx.heap.payloads.internals;
                                let values = &mut cx.heap.values;
                                use combined::{get, set};
                                match insn.op {
                                    Opcode::AddSarGet => {
                                        get::<true, true>(objects, internals, values, regs, group)
                                    }
                                    Opcode::SarGet => {
                                        get::<false, true>(objects, internals, values, regs, group)
                                    }
                                    Opcode::AddGet => {
                                        get::<true, false>(objects, internals, values, regs, group)
                                    }
                                    Opcode::AddSarSet => {
                                        set::<true>(objects, internals, values, regs, group)
                                    }
                                    Opcode::SarSet => {
                                        set::<false>(objects, internals, values, regs, group)
                                    }
                                    Opcode::LoadDiv => combined::load_divide(regs, group),
                                    _ => combined::add_to_int(regs, group),
                                }
                            }
                            None => 0,
                        };
                        if ran != 0 {
                            pc += ran - 1;
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, combined::first(cx, *insn, base, pc))
                    }
                    Opcode::AddI => {
                        let x = reg!(insn.b);
                        if let Some(i) = x.as_int32()
                            && let Some(sum) = i.checked_add(insn.int())
                        {
                            reg!(insn.a) = Value::int32(sum);
                            continue 'dispatch;
                        }
                        if let Some(f) = x.as_f64() {
                            reg!(insn.a) = Value::number(f + f64::from(insn.int()));
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, add_at(cx, x, Value::int32(insn.int()), pc))
                    }
                    Opcode::Add => {
                        let (x, y) = (reg!(insn.b), reg!(insn.c));
                        if let (Some(i), Some(j)) = (x.as_int32(), y.as_int32())
                            && let Some(sum) = i.checked_add(j)
                        {
                            reg!(insn.a) = Value::int32(sum);
                            continue 'dispatch;
                        }
                        if let (Some(f), Some(g)) = (x.as_f64(), y.as_f64()) {
                            reg!(insn.a) = Value::number(f + g);
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, add_at(cx, x, y, pc))
                    }
                    Opcode::Sub | Opcode::SubI => {
                        let x = reg!(insn.b);
                        let y = if insn.op == Opcode::Sub {
                            reg!(insn.c)
                        } else {
                            Value::int32(insn.int())
                        };
                        if let (Some(i), Some(j)) = (x.as_int32(), y.as_int32())
                            && let Some(difference) = i.checked_sub(j)
                        {
                            reg!(insn.a) = Value::int32(difference);
                            continue 'dispatch;
                        }
                        if let (Some(f), Some(g)) = (x.as_f64(), y.as_f64()) {
                            reg!(insn.a) = Value::number(f - g);
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, ops::arith(cx, Arith::Sub, x, y))
                    }
                    Opcode::Mul | Opcode::MulI => {
                        arith!('dispatch, insn, Mul, insn.op == Opcode::MulI)
                    }
                    Opcode::Div => arith!('dispatch, insn, Div, false),
                    Opcode::Mod => arith!('dispatch, insn, Mod, false),
                    Opcode::Pow => arith!('dispatch, insn, Pow, false),
                    Opcode::Shl | Opcode::ShlI => {
                        arith!('dispatch, insn, Shl, insn.op == Opcode::ShlI)
                    }
                    Opcode::Sar | Opcode::SarI => {
                        arith!('dispatch, insn, Sar, insn.op == Opcode::SarI)
                    }
                    Opcode::Shr | Opcode::ShrI => {
                        arith!('dispatch, insn, Shr, insn.op == Opcode::ShrI)
                    }
                    Opcode::BitAnd | Opcode::BitAndI => {
                        arith!('dispatch, insn, BitAnd, insn.op == Opcode::BitAndI)
                    }
                    Opcode::BitOr | Opcode::BitOrI => {
                        arith!('dispatch, insn, BitOr, insn.op == Opcode::BitOrI)
                    }
                    Opcode::BitXor | Opcode::BitXorI => {
                        arith!('dispatch, insn, BitXor, insn.op == Opcode::BitXorI)
                    }

                    // ---- comparisons as values ----
                    Opcode::Lt
                    | Opcode::Lte
                    | Opcode::Gt
                    | Opcode::Gte
                    | Opcode::Eq
                    | Opcode::Neq
                    | Opcode::StrictEq
                    | Opcode::StrictNeq => {
                        let (x, y) = (reg!(insn.b), reg!(insn.c));
                        if let Some(order) = order(x, y) {
                            reg!(insn.a) = Value::bool(JUMP_MASKS[insn.op as usize] & order != 0);
                            continue 'dispatch;
                        }
                        let (test, when) = test_of(insn.op);
                        write!('dispatch,
                            insn.a,
                            test.slow(cx, x, y).map(|holds| Value::bool(holds == when))
                        )
                    }
                    Opcode::InstanceOf => {
                        let (x, y) = (reg!(insn.b), reg!(insn.c));
                        write!('dispatch, insn.a, instance_of_at(cx, x, y, pc))
                    }
                    Opcode::In => {
                        let (x, y) = (reg!(insn.b), reg!(insn.c));
                        write!('dispatch, insn.a, ops::has_property(cx, x, y).map(Value::bool))
                    }

                    // ---- control ----
                    Opcode::Jmp => {
                        pc = insn.imm as usize;
                        continue 'dispatch;
                    }
                    Opcode::JmpBack => {
                        let poll = &mut cx.heap.vm.poll;
                        *poll -= 1;
                        if *poll == 0 {
                            if let Err(throw) = error::poll_interrupts(cx) {
                                break 'op Err(throw);
                            }
                            pc = insn.imm as usize;
                            break 'op Ok(());
                        }
                        pc = insn.imm as usize;
                        continue 'dispatch;
                    }
                    Opcode::JTrue | Opcode::JFalse => {
                        let x = reg!(insn.a);
                        let truthy = match x.truth_quick(cx.heap.html_dda) {
                            Some(value) => value,
                            None => {
                                let truthy = ops::to_boolean(cx.heap, x);
                                regs = window!();
                                truthy
                            }
                        };
                        if truthy == (insn.op == Opcode::JTrue) {
                            branch!('op, insn.imm as usize);
                        }
                        continue 'dispatch;
                    }
                    Opcode::JStrictEq | Opcode::JStrictNeq | Opcode::JIs | Opcode::JIsNot => {
                        let mask = JUMP_MASKS[insn.op as usize];
                        let x = reg!(insn.a);
                        let y = if mask & IMMEDIATE != 0 {
                            Value::special(insn.short())
                        } else {
                            reg!(insn.b)
                        };
                        let holds = match x.strict_eq_quick(y) {
                            Some(holds) => holds,
                            None => {
                                let holds = ops::strict_eq(cx.heap, x, y);
                                regs = window!();
                                holds
                            }
                        };
                        if holds == (mask & EQUAL != 0) {
                            branch!('op, insn.imm as usize);
                        }
                        continue 'dispatch;
                    }
                    Opcode::JUndefinedOrNull
                    | Opcode::JNotUndefinedOrNull
                    | Opcode::JTypeIs
                    | Opcode::JTypeIsNot => {
                        let mask = JUMP_MASKS[insn.op as usize];
                        let x = reg!(insn.a);
                        let holds = if mask & NULLISH != 0 && (x.is_undefined() || x.is_null()) {
                            true
                        } else if mask & NULLISH != 0 && (insn.b == 0 || !cx.heap.html_dda) {
                            false
                        } else {
                            let holds = special_test(cx.heap, x, *insn);
                            regs = window!();
                            holds
                        };
                        if holds == (mask & EQUAL != 0) {
                            branch!('op, insn.imm as usize);
                        }
                        continue 'dispatch;
                    }
                    Opcode::Gosub => {
                        reg!(insn.a) = Value::int32(pc as i32);
                        pc = insn.imm as usize;
                        continue 'dispatch;
                    }
                    Opcode::Ret => {
                        pc = reg!(insn.a).as_int32().expect("a gosub return index") as usize;
                        continue 'dispatch;
                    }
                    Opcode::JLt
                    | Opcode::JLte
                    | Opcode::JGt
                    | Opcode::JGte
                    | Opcode::JNlt
                    | Opcode::JNlte
                    | Opcode::JNgt
                    | Opcode::JNgte
                    | Opcode::JEq
                    | Opcode::JNeq
                    | Opcode::JLtI
                    | Opcode::JLteI
                    | Opcode::JGtI
                    | Opcode::JGteI
                    | Opcode::JNltI
                    | Opcode::JNlteI
                    | Opcode::JNgtI
                    | Opcode::JNgteI
                    | Opcode::JEqI
                    | Opcode::JNeqI
                    | Opcode::JStrictEqI
                    | Opcode::JStrictNeqI => {
                        let insn = *insn;
                        let mask = JUMP_MASKS[insn.op as usize];
                        let x = reg!(insn.a);
                        let y = if mask & IMMEDIATE != 0 {
                            Value::int32(insn.short().into())
                        } else {
                            reg!(insn.b)
                        };
                        let taken = match order(x, y) {
                            Some(order) => mask & order != 0,
                            None => {
                                let (test, when) = jump_of(insn.op);
                                match test.slow(cx, x, y) {
                                    Ok(holds) => {
                                        regs = window!();
                                        holds == when
                                    }
                                    Err(throw) => break 'op Err(throw),
                                }
                            }
                        };
                        if taken {
                            branch!('op, insn.imm as usize);
                        }
                        continue 'dispatch;
                    }

                    // ---- properties ----
                    Opcode::GetField => {
                        let insn = *insn;
                        // The hit reads the heap's arenas as fields, disjoint from
                        // the register file, so the window stays.
                        let object = reg!(insn.b);
                        let site = ic_base + insn.c as usize;
                        let entry = cx.heap.ics.entries[site];
                        let heap = &cx.heap.objects;
                        if let Some(value) = ic::get_hit(
                            heap,
                            &cx.heap.cells,
                            &cx.heap.values,
                            &cx.heap.strings,
                            entry,
                            object,
                        ) {
                            reg!(insn.a) = value;
                            cx.heap.ics.count_hit(IcKind::Get);
                            continue 'dispatch;
                        }
                        let fill = insn.c != FIELD_NO_SITE;
                        write!('dispatch, insn.a, property::get_cached(cx, object, unit.resolve(insn).key(), site, fill))
                    }
                    Opcode::SetField => {
                        let insn = *insn;
                        // The arenas are borrowed as in `GetField`.
                        let (object, value) = (reg!(insn.a), reg!(insn.b));
                        let site = ic_base + insn.c as usize;
                        let entry = cx.heap.ics.entries[site];
                        if ic::set_hit(
                            &mut cx.heap.objects,
                            &cx.heap.cells,
                            &mut cx.heap.values,
                            entry,
                            object,
                            value,
                        ) {
                            cx.heap.ics.count_hit(IcKind::Set);
                            continue 'dispatch;
                        }
                        let fill = insn.c != FIELD_NO_SITE;
                        property::set_cached(
                            cx,
                            object,
                            unit.resolve(insn).key(),
                            value,
                            unit.has(flags::STRICT),
                            site,
                            fill,
                        )
                    }
                    Opcode::GetElem => {
                        let insn = *insn;
                        let (object, key) = (reg!(insn.b), reg!(insn.c));
                        if let (Some(target), Some(index)) = (object.as_object(), key.as_int32())
                            && index >= 0
                        {
                            let header = cx.heap.objects.get(target.index());
                            let elements = header.elements();
                            if (index as u32) < elements.len
                                && (header.kind != ObjectKind::Array
                                    || (index as u32) < header.payload)
                            {
                                let element = cx.heap.values.get(elements, index as u32);
                                if !element.is_empty() {
                                    reg!(insn.a) = element;
                                    continue 'dispatch;
                                }
                            }
                            // A typed array's element.
                            if header.kind == ObjectKind::TypedArray
                                && let Some(element) = typed_get(
                                    &cx.heap.payloads.internals,
                                    header.payload,
                                    index as u32,
                                )
                            {
                                reg!(insn.a) = element;
                                continue 'dispatch;
                            }
                        }
                        let result = get_elem_at(cx, object, key, pc);
                        write!('dispatch, insn.a, result)
                    }
                    Opcode::SetElem => {
                        let insn = *insn;
                        let (object, key, value) = (reg!(insn.a), reg!(insn.b), reg!(insn.c));
                        if let (Some(target), Some(index)) = (object.as_object(), key.as_int32())
                            && index >= 0
                        {
                            let header = cx.heap.objects.get(target.index());
                            let elements = header.elements();
                            // An `arguments` object's mapped indices go through
                            // its cells: only arrays and ordinary objects take the
                            // dense write.
                            if header.kind == ObjectKind::TypedArray {
                                if typed_set(
                                    &mut cx.heap.payloads.internals,
                                    header.payload,
                                    index as u32,
                                    value,
                                ) {
                                    continue 'dispatch;
                                }
                            } else {
                                let length = match header.kind {
                                    ObjectKind::Array => header.payload,
                                    ObjectKind::Ordinary => elements.len,
                                    _ => 0,
                                };
                                // A hole defers to the chain unless no prototype
                                // can intercept it.
                                if (index as u32) < elements.len.min(length)
                                    && (cx.heap.holes_writable
                                        || !cx.heap.values.get(elements, index as u32).is_empty())
                                {
                                    cx.heap.values.set(elements, index as u32, value);
                                    continue 'dispatch;
                                }
                            }
                        }
                        set_elem(cx, object, key, value, unit.has(flags::STRICT))
                    }

                    // ---- globals ----
                    Opcode::GetGlobal | Opcode::GetGlobalOrUndefined => {
                        // One generation compare and a load.
                        let site = ic_base + global_site(*insn);
                        let entry = cx.heap.ics.entries[site];
                        if entry.w0 == cx.heap.global_generation {
                            reg!(insn.a) = cx.heap.values.get_at(entry.w1);
                            cx.heap.ics.count_hit(IcKind::Global);
                            continue 'dispatch;
                        }
                        write!('dispatch, insn.a, get_global(cx, unit.resolve(*insn), site))
                    }
                    Opcode::SetGlobal => {
                        let value = reg!(insn.a);
                        let site = ic_base + global_site(*insn);
                        let entry = cx.heap.ics.entries[site];
                        if entry.w0 == cx.heap.global_generation
                            && entry.w2 & u32::from(PropertyFlags::WRITABLE) != 0
                        {
                            cx.heap.values.set_at(entry.w1, value);
                            cx.heap.ics.count_hit(IcKind::Global);
                            continue 'dispatch;
                        }
                        set_global(
                            cx,
                            unit.resolve(*insn),
                            value,
                            unit.has(flags::STRICT),
                            site,
                        )
                    }

                    // ---- captured bindings ----
                    Opcode::NewCell => {
                        let value = reg!(insn.b);
                        write!('dispatch, insn.a, new_cell(cx, value))
                    }
                    Opcode::NewCellEmpty => write!('dispatch, insn.a, new_cell(cx, Value::EMPTY)),
                    Opcode::CloseCell => {
                        let old = cell(reg!(insn.a));
                        let value = cx.heap.cell_get(old);
                        write!('dispatch, insn.a, new_cell(cx, value))
                    }
                    Opcode::LoadCell => {
                        let cell = cell(reg!(insn.b));
                        reg!(insn.a) = cx.heap.objects.get(cell.index()).cell_value();
                        continue 'dispatch;
                    }
                    Opcode::StoreCell => {
                        let (cell, value) = (cell(reg!(insn.a)), reg!(insn.b));
                        cx.heap.objects.get_mut(cell.index()).set_cell_value(value);
                        continue 'dispatch;
                    }
                    Opcode::CheckCellInit => {
                        let cell = cell(reg!(insn.a));
                        let value = cx.heap.objects.get(cell.index()).cell_value();
                        if !value.is_empty() {
                            continue 'dispatch;
                        }
                        Err(local_binding_error(cx, unit.resolve(*insn)))
                    }
                    Opcode::LoadCaptured => {
                        let cell = captured!(insn.imm);
                        let value = cx.heap.objects.get(cell.index()).cell_value();
                        reg!(insn.a) = value;
                        pc += usize::from(insn.b) & usize::from(!value.is_empty());
                        continue 'dispatch;
                    }
                    Opcode::StoreCaptured => {
                        let value = reg!(insn.a);
                        let cell = captured!(insn.imm);
                        cx.heap.objects.get_mut(cell.index()).set_cell_value(value);
                        continue 'dispatch;
                    }

                    Opcode::InitField => {
                        let next = init_fields(cx.heap, base, code, pc - 1);
                        regs = window!();
                        if next >= pc {
                            pc = next;
                            continue 'dispatch;
                        }
                        let frame = current_frame!();
                        rare_at(cx, &frame, unit, *insn, pc)
                    }

                    // ---- rare forms, out of line ----
                    Opcode::AsyncStart
                    | Opcode::DefineGetter
                    | Opcode::DefineSetter
                    | Opcode::DefineField
                    | Opcode::DefineElem
                    | Opcode::DeleteField
                    | Opcode::DeleteElem
                    | Opcode::DefineGlobal
                    | Opcode::DeclareGlobal
                    | Opcode::DeclareGlobalLet
                    | Opcode::DeclareGlobalConst
                    | Opcode::CheckGlobalVar
                    | Opcode::CheckGlobalLexical
                    | Opcode::DeleteGlobal
                    | Opcode::NewSpill
                    | Opcode::LoadSlot
                    | Opcode::StoreSlot
                    | Opcode::NewArguments
                    | Opcode::Rest
                    | Opcode::LoadNewTarget
                    | Opcode::NewRegExp
                    | Opcode::NewArrayK
                    | Opcode::FinishObjectLit
                    | Opcode::ForInStart
                    | Opcode::AppendSpread
                    | Opcode::ThrowInternal
                    | Opcode::CheckCtor
                    | Opcode::LoadHomeObject
                    | Opcode::ToObject
                    | Opcode::SetProto
                    | Opcode::DefineMethod
                    | Opcode::DefineMethodComputed
                    | Opcode::SetFunctionName
                    | Opcode::ThrowType
                    | Opcode::ThrowReference
                    | Opcode::ImportCall
                    | Opcode::ImportDefer
                    | Opcode::ImportSource
                    | Opcode::ConcatN
                    | Opcode::HasBinding
                    | Opcode::DeleteBinding
                    | Opcode::NewVarObject
                    | Opcode::ReserveIndices
                    | Opcode::DefineVar
                    | Opcode::ThrowRedeclaration
                    | Opcode::ToTemplateString
                    | Opcode::Dispose => {
                        let frame = current_frame!();
                        rare_at(cx, &frame, unit, *insn, pc)
                    }
                    Opcode::IterStart
                    | Opcode::IterNext
                    | Opcode::IterClose
                    | Opcode::IterCloseThrow
                    | Opcode::IterCallNext
                    | Opcode::IterCall
                    | Opcode::IterCheckObject
                    | Opcode::IterStartAsync
                    | Opcode::IterNextRaw
                    | Opcode::IterSkip
                    | Opcode::IterResult => {
                        let frame = current_frame!();
                        iter_at(cx, &frame, *insn, pc)
                    }
                    Opcode::MakeClass
                    | Opcode::InstallFields
                    | Opcode::InitFields
                    | Opcode::RunStaticInit
                    | Opcode::CallStaticBlock
                    | Opcode::GetSuper
                    | Opcode::GetSuperValue
                    | Opcode::PutSuperValue
                    | Opcode::InitDerived
                    | Opcode::InitThis
                    | Opcode::InitThisCell
                    | Opcode::InitThisCaptured
                    | Opcode::CheckDerivedReturn
                    | Opcode::NewPrivateName
                    | Opcode::SetHomeObject
                    | Opcode::NamePrivateMethod
                    | Opcode::GetPrivate
                    | Opcode::PutPrivate
                    | Opcode::DefinePrivate
                    | Opcode::PrivateIn
                    | Opcode::GetPrivateMethod
                    | Opcode::CallPrivateGetter
                    | Opcode::CallPrivateSetter
                    | Opcode::PrivateBrandIn
                    | Opcode::CopyData
                    | Opcode::CopyDataExcluded
                    | Opcode::GlobalRef
                    | Opcode::GetRef
                    | Opcode::PutRef => {
                        let frame = current_frame!();
                        class_at(cx, &frame, unit, *insn, pc)
                    }
                    Opcode::ForInNext => {
                        let iterator = reg!(insn.b);
                        match property::for_in_next(cx, iterator) {
                            Ok(Some(key)) => {
                                pc = insn.imm as usize;
                                set!('dispatch, insn.a, key)
                            }
                            Ok(None) => Ok(()),
                            Err(throw) => Err(throw),
                        }
                    }

                    Opcode::DirectEval => {
                        let frame = current_frame!();
                        super::environment::direct_eval(cx, &frame, unit, *insn, pc)
                            // The instruction stands for the call after it.
                            .map(|evaluated| pc += usize::from(evaluated))
                    }

                    // ---- allocation ----
                    Opcode::NewObject | Opcode::NewObjectLit => {
                        write!('dispatch, insn.a, new_object(cx, unit, *insn))
                    }
                    Opcode::NewArray => write!('dispatch, insn.a, new_array(cx, base, *insn)),
                    Opcode::MakeClosure => {
                        let frame = current_frame!();
                        write!('dispatch, insn.a, make_closure(cx, &frame, unit, insn.imm))
                    }

                    // ---- calls ----
                    Opcode::Call
                    | Opcode::CallMethod
                    | Opcode::TailCall
                    | Opcode::TailCallMethod
                    | Opcode::New
                    | Opcode::CallSpread
                    | Opcode::NewSpread => {
                        let mut next_frame;
                        let result = if matches!(insn.op, Opcode::Call | Opcode::CallMethod) {
                            let b = insn.b as usize;
                            let method = insn.op == Opcode::CallMethod;
                            let at = b + usize::from(method);
                            let function = reg!(at);
                            let this = if method { reg!(b) } else { Value::UNDEFINED };
                            let target = if let Some(object) = function.as_object()
                                && cx.heap.object_kind(object) == ObjectKind::Function
                            {
                                let record = cx.heap.function_record(object);
                                if record.realm != cx.heap.realm {
                                    Callee::Foreign(record.realm)
                                } else if record.bytecode != NONE {
                                    let bytecode = BytecodeId(record.bytecode);
                                    let id = cx.heap.bytecode_unit(bytecode);
                                    if !id.is_dynamic() {
                                        let (next, plan) = cx.static_code.call_entry(id);
                                        let next_base = base + at;
                                        if !matches!(
                                            plan,
                                            crate::bytecode::call_plan::CallPlan::None
                                        ) {
                                            let value = call_plan::value(
                                                cx,
                                                next,
                                                plan,
                                                next_base,
                                                insn.c as usize,
                                                this,
                                                bytecode,
                                            );
                                            if !value.is_empty() {
                                                set!('dispatch, insn.a, value)
                                            }
                                        }
                                        match enter_plain(
                                            cx,
                                            next,
                                            id,
                                            object,
                                            bytecode,
                                            next_base,
                                            insn.c,
                                            this,
                                            pc,
                                            base + insn.a as usize,
                                        ) {
                                            Ok(()) => {
                                                if held.is_some() {
                                                    clear_dynamic_unit(&mut held);
                                                }
                                                unit = next;
                                                code = &unit.code;
                                                base = next_base;

                                                ic_base = unit.active_ic_base();
                                                captures = NONE;
                                                pc = 0;
                                                regs = window!();
                                                continue 'dispatch;
                                            }
                                            Err(throw) => {
                                                match entry_failed(cx, next, throw, false) {
                                                    Ok(value) => set!('dispatch, insn.a, value),
                                                    Err(throw) => break 'op Err(throw),
                                                }
                                            }
                                        }
                                    }
                                    Callee::Bytecode(object, bytecode)
                                } else {
                                    match Native::from_index(record.native) {
                                        Some(native) => Callee::Native(native),
                                        None => Callee::NotCallable,
                                    }
                                }
                            } else {
                                Callee::NotCallable
                            };
                            next_frame = current_frame!();
                            invoke::<false, false>(
                                cx,
                                &mut next_frame,
                                unit,
                                function,
                                target,
                                at,
                                this,
                                insn.c as usize,
                                pc,
                                insn.a,
                                None,
                            )
                        } else {
                            next_frame = current_frame!();
                            special_call(cx, &mut next_frame, unit, *insn, pc)
                        };
                        called!('dispatch, 'restore, insn, next_frame => result)
                    }
                    Opcode::Return | Opcode::ReturnUndefined => {
                        let value = if insn.op == Opcode::Return {
                            reg!(insn.a)
                        } else {
                            Value::UNDEFINED
                        };
                        // A plain call's frame (not an entry, a construction or
                        // a tail call) returns to the frame below, loaded once;
                        // the backtrace's `VIA_*` marks do not matter here.
                        // Its fields are read one by one: a load of the whole
                        // frame would wait for the call's stores to finish.
                        let vm = &mut cx.heap.vm;
                        if let [.., caller, frame] = &vm.frames[..]
                            && frame.flags
                                & (frame_flags::ENTRY
                                    | frame_flags::CONSTRUCT
                                    | frame_flags::TAIL
                                    | frame_flags::WALK
                                    | frame_flags::ASYNC)
                                == 0
                        {
                            let resume = Resume {
                                pc: frame.return_pc,
                                dst: frame.return_dst,
                                value,
                            };
                            if caller.unit.is_dynamic() | held.is_some() {
                                vm.frames.truncate(vm.frames.len() - 1);
                                break 'restore Returned::Resume(resume);
                            }
                            unit = cx.static_code.get(caller.unit);
                            code = &unit.code;
                            base = caller.base as usize;
                            ic_base = unit.active_ic_base();
                            captures = NONE;
                            let end = frame_end(caller, unit);
                            vm.frames.truncate(vm.frames.len() - 1);
                            if end > vm.top {
                                raise_top(cx, end);
                            } else {
                                vm.top = end;
                            }
                            pc = resume.pc as usize;
                            regs = window!();
                            regs[resume.dst as usize - base] = resume.value;
                            continue 'dispatch;
                        }
                        break 'restore return_slow(cx, value, unit, pc);
                    }
                    Opcode::Throw => Err(Throw(reg!(insn.a))),

                    // ---- suspension, out of line ----
                    Opcode::CompileLazy
                    | Opcode::InitialYield
                    | Opcode::Yield
                    | Opcode::YieldStar
                    | Opcode::Await => {
                        break 'restore suspend_op(cx, unit, *insn, pc);
                    }
                }
            };

            // A slow path finished: continue 'dispatch, or unwind its throw.
            let Err(Throw(thrown)) = outcome else {
                regs = window!();
                continue 'dispatch;
            };
            // The helpers take the next instruction: the loop would keep this
            // one's index in a stack slot for every instruction it runs.
            break 'restore unwind(cx, thrown, unit, pc);
        };
        match returned {
            Returned::Exit(value) => return value,
            Returned::Resume(resume) => {
                // First: the value's register may be among those it clears.
                restore_roots(cx);
                cx.heap.vm.registers[resume.dst as usize] = resume.value;
                pc = resume.pc as usize;
            }
        }
        let caller = current_frame!();
        set_unit!(caller.unit);
        code = &unit.code;
        base = caller.base as usize;
        ic_base = unit.active_ic_base();
        captures = NONE;
        regs = window!();
    }
}

/// The instruction of `unit` before `next` threw: what the loop does then.
#[cold]
#[inline(never)]
fn unwind(cx: &mut Cx<'_>, thrown: Value, unit: &CodeUnit, next: usize) -> Returned {
    // Place the fault before unwinding removes any backtrace frames.
    error::place_frame(cx, thrown, unit, next as u32);
    if cx.heap.vm.interrupted {
        return Returned::Exit(Err(unwind_uncatchable(cx, thrown)));
    }
    unwind_catchable(cx, thrown, next)
}

/// Enters the getter that the instruction before `next` left; one that cannot be entered unwinds.
#[inline(never)]
fn getter_or_unwind(cx: &mut Cx<'_>, next: usize) -> Returned {
    let id = top_frame(&cx.heap.vm.frames).unit;
    let unit = cx.unit(id);
    match enter_getter(cx, unit.code[next - 1].a, next) {
        Ok(resume) => Returned::Resume(resume),
        Err(Throw(thrown)) => unwind(cx, thrown, &unit, next),
    }
}

/// Handler search is cold. No allocation occurs while frames are popped, but
/// for the rejected promise of an async body, which its caller receives;
/// the shared continuation restores the handler's roots before writing its value.
/// `next` is the instruction after the one that threw. [`Value::EMPTY`] is no throw but a getter
/// to enter ([`getter_value`]): here, so that the loop has no code for it.
#[cold]
#[inline(never)]
fn unwind_catchable(cx: &mut Cx<'_>, mut thrown: Value, mut next: usize) -> Returned {
    if thrown.is_empty() {
        return getter_or_unwind(cx, next);
    }
    loop {
        let at = next - 1;
        let frame = top_frame(&cx.heap.vm.frames);
        let unit = cx.unit(frame.unit);
        if let Some(handler) = unit
            .handlers()
            .iter()
            .find(|handler| handler.start as usize <= at && at < handler.end as usize)
        {
            return Returned::Resume(Resume {
                pc: handler.target,
                dst: frame.base + u32::from(handler.register),
                value: thrown,
            });
        }
        if frame.flags & frame_flags::ASYNC != 0 {
            match finish_async(cx, Err(Throw(thrown))) {
                Ok(returned) => return returned,
                // No room for the promise: the call itself throws.
                Err(Throw(error)) if error::catchable(cx) => thrown = error,
                Err(Throw(error)) => return Returned::Exit(Err(unwind_uncatchable(cx, error))),
            }
        }
        let done = cx.heap.vm.frames.pop().expect("an unwinding frame");
        if done.flags & frame_flags::ENTRY != 0 {
            return Returned::Exit(Err(Throw(thrown)));
        }
        if done.flags & frame_flags::WALK != 0 {
            walk::end(cx);
        }
        let caller = top_frame(&cx.heap.vm.frames);
        let caller_unit = cx.unit(caller.unit);
        raise_top(cx, frame_end(&caller, &caller_unit));
        next = done.return_pc as usize;
    }
}

/// The unwinding of an uncatchable throw (an interrupt): every frame of
/// this run, up to and including its entry frame, is popped without a
/// handler search.
#[cold]
#[inline(never)]
fn unwind_uncatchable(cx: &mut Cx<'_>, thrown: Value) -> Throw {
    while let Some(done) = cx.heap.vm.frames.pop() {
        if done.flags & frame_flags::ENTRY != 0 {
            break;
        }
        if done.flags & frame_flags::WALK != 0 {
            walk::end(cx);
        }
    }
    Throw(thrown)
}

/// `NewArray a, b, imm`: an array of the `imm` registers from `b`.
#[inline(never)]
fn new_array(cx: &mut Cx<'_>, base: usize, insn: Insn) -> Result<Value, Throw> {
    let prototype = cx.realm.intrinsic(Intrinsic::ArrayPrototype);
    let array = cx
        .heap
        .alloc_array(Some(prototype), insn.imm)
        .map_err(|error| error::heap_error(cx, error))?;
    let first = base + insn.b as usize;
    let heap = &mut *cx.heap;
    let elements = heap.header(array).elements();
    for index in 0..insn.imm {
        let value = heap.vm.registers[first + index as usize];
        heap.values.set(elements, index, value);
    }
    heap.set_array_length(array, insn.imm);
    Ok(Value::object(array))
}

fn new_array_constants(cx: &mut Cx<'_>, bytecode: BytecodeId, insn: Insn) -> Result<Value, Throw> {
    let count = u32::from(u16::from_le_bytes([insn.b, insn.c]));
    let prototype = cx.realm.intrinsic(Intrinsic::ArrayPrototype);
    let array = cx
        .heap
        .alloc_array(Some(prototype), count)
        .map_err(|error| error::heap_error(cx, error))?;
    let heap = &mut *cx.heap;
    let elements = heap.header(array).elements();
    for index in 0..count {
        let value = heap.bytecode_constant(bytecode, insn.imm + index);
        heap.values.set(elements, index, value);
    }
    heap.set_array_length(array, count);
    Ok(Value::object(array))
}

/// `NewObject` and `NewObjectLit`: the second gives the object the shape its
/// literal had the last time, whose slots [`init_fields`] then fills.
#[inline(never)]
fn new_object(cx: &mut Cx<'_>, unit: &CodeUnit, insn: Insn) -> Result<Value, Throw> {
    let prototype = cx.realm.intrinsic(Intrinsic::ObjectPrototype);
    let slots = if insn.imm == 0 {
        MIN_OPEN_SLOTS
    } else {
        insn.imm
    };
    let object = cx
        .heap
        .alloc_object(ObjectKind::Ordinary, Some(prototype), slots)
        .map_err(|error| error::heap_error(cx, error))?;
    if insn.op == Opcode::NewObjectLit && insn.c != FIELD_NO_SITE {
        // Allocation may collect and clear the weak shape. Read it afterwards.
        let entry = cx.heap.ics.entry(unit.active_ic_base() + insn.c as usize);
        if entry.is_filled() {
            cx.heap.objects.get_mut(object.0).shape = ShapeId(entry.w0);
            cx.heap.ics.count_hit(IcKind::Literal);
        }
    }
    Ok(Value::object(object))
}

/// The run of `InitField`s at `at` on an object that has its literal's shape
/// already, with the `FinishObjectLit` that would publish that same shape.
/// Returns the pc after what it did: `at` when the first field is still to be
/// added.
#[inline(never)]
fn init_fields(heap: &mut Heap, base: usize, code: &[Insn], mut at: usize) -> usize {
    let start = at;
    let register = code[at].a;
    let object = heap.vm.registers[base + register as usize]
        .as_object()
        .expect("a literal object");
    let header = heap.objects.get(object.0);
    let width = heap.shapes.get(header.shape.0).width;
    let slots = header.slots();
    while let Some(insn) = code.get(at)
        && insn.a == register
    {
        match insn.op {
            Opcode::InitField if u32::from(insn.c) < width => {
                let value = heap.vm.registers[base + insn.b as usize];
                heap.values.set(slots, u32::from(insn.c), value);
            }
            Opcode::FinishObjectLit if at > start => {}
            _ => break,
        }
        at += 1;
    }
    at
}

/// How two numbers compare, as one of the [`LESS`], [`EQUAL`], [`GREATER`]
/// and [`UNORDERED`] bits; `None` unless both are numbers.
#[inline(always)]
fn order(x: Value, y: Value) -> Option<u8> {
    if let (Some(i), Some(j)) = (x.as_int32(), y.as_int32()) {
        return Some(match i.cmp(&j) {
            Ordering::Less => LESS,
            Ordering::Equal => EQUAL,
            Ordering::Greater => GREATER,
        });
    }
    let (f, g) = (x.as_f64()?, y.as_f64()?);
    Some(match f.partial_cmp(&g) {
        Some(Ordering::Less) => LESS,
        Some(Ordering::Equal) => EQUAL,
        Some(Ordering::Greater) => GREATER,
        None => UNORDERED,
    })
}

const LESS: u8 = 1 << 0;
const EQUAL: u8 = 1 << 1;
const GREATER: u8 = 1 << 2;
const UNORDERED: u8 = 1 << 3;
/// A compare-jump's right operand is the `i16` literal.
const IMMEDIATE: u8 = 1 << 4;
/// A jump tests its operand for `undefined` and `null`.
const NULLISH: u8 = 1 << 5;

/// Per opcode, the orders of two numbers for which a compare-jump is taken or
/// a comparison is true (`==` and `===` agree on numbers), and
/// [`IMMEDIATE`]. A test that is not of an order has [`EQUAL`] when it is
/// taken for the values that pass. Zero for every other opcode.
static JUMP_MASKS: [u8; 256] = {
    let mut masks = [0u8; 256];
    let mut index = 0;
    while index < Opcode::ALL.len() {
        let op = Opcode::ALL[index];
        let unordered_not = LESS | EQUAL | GREATER | UNORDERED;
        let mask = match op {
            Opcode::JLt | Opcode::JLtI | Opcode::Lt => LESS,
            Opcode::JLte | Opcode::JLteI | Opcode::Lte => LESS | EQUAL,
            Opcode::JGt | Opcode::JGtI | Opcode::Gt => GREATER,
            Opcode::JGte | Opcode::JGteI | Opcode::Gte => GREATER | EQUAL,
            Opcode::JNlt | Opcode::JNltI => unordered_not & !LESS,
            Opcode::JNlte | Opcode::JNlteI => unordered_not & !(LESS | EQUAL),
            Opcode::JNgt | Opcode::JNgtI => unordered_not & !GREATER,
            Opcode::JNgte | Opcode::JNgteI => unordered_not & !(GREATER | EQUAL),
            Opcode::JEq | Opcode::JEqI | Opcode::JStrictEqI | Opcode::Eq | Opcode::StrictEq => {
                EQUAL
            }
            Opcode::JNeq
            | Opcode::JNeqI
            | Opcode::JStrictNeqI
            | Opcode::Neq
            | Opcode::StrictNeq => unordered_not & !EQUAL,
            Opcode::JStrictEq | Opcode::JIs | Opcode::JTypeIs => EQUAL,
            Opcode::JUndefinedOrNull => EQUAL | NULLISH,
            Opcode::JNotUndefinedOrNull => NULLISH,
            _ => 0,
        };
        let immediate = match op.format() {
            crate::bytecode::Format::AShortJump => IMMEDIATE,
            _ => 0,
        };
        masks[op as usize] = mask | immediate;
        index += 1;
    }
    masks
};

/// A comparison the loop evaluates: a relation, `==` or `===`.
#[derive(Clone, Copy)]
enum Test {
    Relation(Relation),
    Loose,
    Strict,
}

impl Test {
    /// `==` and `===` decided from the bits, before the general algorithms: the
    /// same value that is not a double (`NaN` is not equal to itself), and
    /// `null` or `undefined` against anything (measured on Richards'
    /// `x == null` tests). `None` for the rest.
    #[inline(always)]
    fn quick(self, heap: &Heap, x: Value, y: Value) -> Option<bool> {
        // Kept out of the comparison arms (it is called from `slow`), whose
        // size the hot numeric loops are sensitive to.
        if matches!(self, Test::Relation(_)) {
            return None;
        }
        if x == y && !x.is_double() {
            return Some(true);
        }
        let nullish = |value: Value| value.is_undefined() || value.is_null();
        match self {
            // Against `null` or `undefined`, an object is equal only if it
            // is `IsHTMLDDA`.
            Test::Loose if nullish(x) || nullish(y) => Some(
                (nullish(x) || ops::is_html_dda(heap, x))
                    && (nullish(y) || ops::is_html_dda(heap, y)),
            ),
            Test::Loose if nullish(x) && nullish(y) => Some(true),
            // Different bits: equal only between numbers, strings or
            // BigInts of equal value.
            Test::Strict
                if nullish(x)
                    || nullish(y)
                    || x.as_bool().is_some()
                    || y.as_bool().is_some()
                    || x.as_object().is_some()
                    || y.as_object().is_some() =>
            {
                Some(false)
            }
            _ => None,
        }
    }

    #[inline(never)]
    fn slow(self, cx: &mut Cx<'_>, x: Value, y: Value) -> Result<bool, Throw> {
        if let Some(holds) = self.quick(cx.heap, x, y) {
            return Ok(holds);
        }
        match self {
            Test::Relation(relation) => ops::relation(cx, relation, x, y),
            Test::Loose => ops::loose_eq(cx, x, y),
            Test::Strict => Ok(ops::strict_eq(cx.heap, x, y)),
        }
    }
}

/// The compare-jumps' tests that read the heap: `typeof`, and whether an
/// object is equal to `null`.
#[inline(never)]
fn special_test(heap: &Heap, value: Value, insn: Insn) -> bool {
    match insn.op {
        Opcode::JTypeIs | Opcode::JTypeIsNot => ops::type_is(heap, value, insn.short()),
        _ => ops::is_html_dda(heap, value),
    }
}

/// A value comparison's test and the result that makes it true, for the
/// slow path.
fn test_of(op: Opcode) -> (Test, bool) {
    match op {
        Opcode::Lt => (Test::Relation(Relation::Lt), true),
        Opcode::Lte => (Test::Relation(Relation::Lte), true),
        Opcode::Gt => (Test::Relation(Relation::Gt), true),
        Opcode::Gte => (Test::Relation(Relation::Gte), true),
        Opcode::Eq => (Test::Loose, true),
        Opcode::Neq => (Test::Loose, false),
        Opcode::StrictEq => (Test::Strict, true),
        _ => (Test::Strict, false),
    }
}

/// A compare-jump's test and the result that takes it, for the slow path.
fn jump_of(op: Opcode) -> (Test, bool) {
    use Relation as R;
    use Test as T;
    match op {
        Opcode::JLt => (T::Relation(R::Lt), true),
        Opcode::JLte => (T::Relation(R::Lte), true),
        Opcode::JGt => (T::Relation(R::Gt), true),
        Opcode::JGte => (T::Relation(R::Gte), true),
        Opcode::JNlt => (T::Relation(R::Lt), false),
        Opcode::JNlte => (T::Relation(R::Lte), false),
        Opcode::JNgt => (T::Relation(R::Gt), false),
        Opcode::JNgte => (T::Relation(R::Gte), false),
        Opcode::JEq => (T::Loose, true),
        Opcode::JNeq => (T::Loose, false),
        Opcode::JLtI => (T::Relation(R::Lt), true),
        Opcode::JLteI => (T::Relation(R::Lte), true),
        Opcode::JGtI => (T::Relation(R::Gt), true),
        Opcode::JGteI => (T::Relation(R::Gte), true),
        Opcode::JNltI => (T::Relation(R::Lt), false),
        Opcode::JNlteI => (T::Relation(R::Lte), false),
        Opcode::JNgtI => (T::Relation(R::Gt), false),
        Opcode::JNgteI => (T::Relation(R::Gte), false),
        Opcode::JEqI => (T::Loose, true),
        Opcode::JNeqI => (T::Loose, false),
        Opcode::JStrictEqI => (T::Strict, true),
        _ => (T::Strict, false),
    }
}

/// `x op y` for two numbers; `None` sends the operation to the slow path.
#[inline]
fn arith_fast(op: Arith, x: Value, y: Value) -> Option<Value> {
    if let (Some(i), Some(j)) = (x.as_int32(), y.as_int32()) {
        let shift = j as u32 & 31;
        let value = match op {
            Arith::Mul => mul_int(i, j),
            Arith::Mod => mod_int(i, j),
            Arith::Shl => Some(Value::int32(i.wrapping_shl(shift))),
            Arith::Sar => Some(Value::int32(i >> shift)),
            Arith::Shr => i32::try_from((i as u32) >> shift).ok().map(Value::int32),
            Arith::BitAnd => Some(Value::int32(i & j)),
            Arith::BitOr => Some(Value::int32(i | j)),
            Arith::BitXor => Some(Value::int32(i ^ j)),
            Arith::Add | Arith::Sub | Arith::Div | Arith::Pow => None,
        };
        if value.is_some() {
            return value;
        }
    }
    if matches!(op, Arith::Mul | Arith::Div) && x.is_number() && y.is_number() {
        let (f, g) = (x.as_f64()?, y.as_f64()?);
        // The double forms of the hottest operators stay in the arm. A
        // product stays a double, as a sum does; a quotient becomes an
        // `Int32` when it is one, since it is often an index.
        return Some(match op {
            Arith::Mul => Value::number(f * g),
            Arith::Div => divide_numbers(f, g),
            _ => unreachable!("a product or quotient"),
        });
    }
    None
}

// Quotient normalization has several conversion checks. Keep that sequence
// behind one call rather than expanding it into the dispatch loop.
#[inline(never)]
fn divide_numbers(x: f64, y: f64) -> Value {
    number::number(x / y)
}

/// Decode the operation only after the specialized numeric path misses.
/// Sharing this continuation keeps conversions and exceptions out of the
/// hot arms, without duplicating their call/throw machinery per operator.
#[inline(never)]
fn arith_slow(cx: &mut Cx<'_>, op: Opcode, x: Value, y: Value) -> Result<Value, Throw> {
    let op = match op {
        Opcode::Mul | Opcode::MulI => Arith::Mul,
        Opcode::Div => Arith::Div,
        Opcode::Mod => Arith::Mod,
        Opcode::Pow => Arith::Pow,
        Opcode::Shl | Opcode::ShlI => Arith::Shl,
        Opcode::Sar | Opcode::SarI => Arith::Sar,
        Opcode::Shr | Opcode::ShrI => Arith::Shr,
        Opcode::BitAnd | Opcode::BitAndI => Arith::BitAnd,
        Opcode::BitOr | Opcode::BitOrI => Arith::BitOr,
        Opcode::BitXor | Opcode::BitXorI => Arith::BitXor,
        _ => unreachable!("an arithmetic opcode"),
    };
    ops::arith(cx, op, x, y)
}

/// `Neg`, `Plus`, `ToNumeric` and `BitNot` on numbers.
#[inline(always)]
fn unary_fast(op: Opcode, x: Value) -> Option<Value> {
    if let Some(i) = x.as_int32() {
        return match op {
            Opcode::Neg if i != 0 && i != i32::MIN => Some(Value::int32(-i)),
            Opcode::Neg => None,
            Opcode::BitNot => Some(Value::int32(!i)),
            _ => Some(x),
        };
    }
    match op {
        Opcode::Plus | Opcode::ToNumeric if x.is_number() => Some(x),
        Opcode::Neg if x.is_double() => Some(number::number(-x.as_f64()?)),
        _ => None,
    }
}

/// The completion to install after the dispatch loop restores its caller.
/// No allocation may occur between popping the callee and rooting this value.
struct Resume {
    pc: u32,
    dst: u32,
    value: Value,
}

enum Returned {
    /// The entry frame returned this value, or a throw left it.
    Exit(Result<Value, Throw>),
    /// The caller is on top; restore its roots before installing the value.
    Resume(Resume),
}

/// `CompileLazy`: the running frame, a stub's, becomes one over the code the
/// stub stands for, at its start.
#[cold]
#[inline(never)]
fn enter_compiled(cx: &mut Cx<'_>, frame: &Frame, stub: &CodeUnit) -> Result<Returned, Throw> {
    // Nothing names a dynamic stub once its function's record and the frame
    // have switched, but the loop still runs it until this returns, and
    // entering the compiled unit can allocate (an interrupt's error).
    let pins = cx.heap.code.pin_mark();
    if frame.unit.is_dynamic() {
        cx.heap
            .code
            .pin(frame.unit)
            .map_err(|err| error::heap_error(cx, err))?;
    }
    let result = enter_compiled_pinned(cx, frame, stub);
    cx.heap.code.unpin(pins);
    result
}

fn enter_compiled_pinned(
    cx: &mut Cx<'_>,
    frame: &Frame,
    stub: &CodeUnit,
) -> Result<Returned, Throw> {
    let (base, argc) = (frame.base as usize, frame.argc as usize);
    super::compile::compile_stub(cx, frame.bytecode, stub, frame.unit.is_dynamic())?;
    let id = cx.heap.bytecode_unit(frame.bytecode);
    let unit = cx.unit(id);
    let vm = &mut cx.heap.vm;
    vm.frames.last_mut().expect("the stub's frame").unit = id;
    let this = vm.registers[base];
    let new_target = vm.registers[base + 1];
    // The arguments, kept above the stub's registers, return to where the
    // call put them.
    let arguments = base + stub.register_count as usize;
    vm.registers
        .copy_within(arguments..arguments + argc, base + 1);
    match prepare_frame_slow(cx, &unit, base, argc, this, frame.function) {
        Ok(end) => {
            cx.heap.vm.top = end;
            write_new_target(cx, base, &unit, new_target);
            Ok(Returned::Resume(Resume {
                pc: 0,
                dst: frame.base,
                value: cx.heap.vm.registers[base],
            }))
        }
        Err(throw) => {
            let promise = entry_failed(cx, &unit, throw, false)?;
            finish_return(cx, promise)
        }
    }
}

/// The suspension opcodes, and `CompileLazy`. Each saves the running frame into its activation
/// record and leaves it: `InitialYield` returns the new generator to the
/// caller, an async function's first `Await` its promise; `Yield`, `YieldStar`
/// and every later `Await` leave the nested loop of the resumption (their
/// frame is its entry frame).
#[inline(never)]
fn suspend_op(cx: &mut Cx<'_>, unit: &CodeUnit, insn: Insn, pc: usize) -> Returned {
    let frame = top_frame(&cx.heap.vm.frames);
    let outer = core::mem::replace(&mut cx.site_pc, pc as u32);
    let result = suspension(cx, &frame, unit, insn, pc);
    cx.site_pc = outer;
    result.unwrap_or_else(|Throw(thrown)| unwind(cx, thrown, unit, pc))
}

fn suspension(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    insn: Insn,
    pc: usize,
) -> Result<Returned, Throw> {
    use super::suspend;
    use crate::heap::object::InternalTag;
    match insn.op {
        Opcode::CompileLazy => enter_compiled(cx, frame, unit),
        Opcode::InitialYield => {
            let asynchronous = unit.has(flags::ASYNC);
            let prototype = suspend::generator_prototype(cx, frame.function, asynchronous)?;
            let (tag, aux) = if asynchronous {
                (InternalTag::AsyncGenerator, Value::UNDEFINED)
            } else {
                (InternalTag::Generator, Value::UNDEFINED)
            };
            let record = suspend::new_record(cx, tag, prototype, frame, unit, aux)?;
            suspend::save_frame(cx, frame, unit, pc as u32, record, suspend::START);
            finish_return(cx, Value::object(record))
        }
        Opcode::Yield | Opcode::YieldStar => {
            let record = *cx.heap.vm.active.last().expect("a running generator");
            let value = cx.heap.vm.registers[frame.base as usize + insn.a as usize];
            suspend::save_frame(cx, frame, unit, pc as u32, record, suspend::YIELD);
            finish_return(cx, value)
        }
        _ if frame.flags & frame_flags::ASYNC != 0 => {
            let value = cx.heap.vm.registers[frame.base as usize + insn.a as usize];
            let mark = cx.heap.roots().mark();
            let promise = suspend::first_await(cx, frame, unit, pc as u32, value);
            cx.heap.roots().truncate(mark);
            let promise = promise?;
            let mut done = cx.heap.vm.frames.pop().expect("the async frame");
            done.flags &= !frame_flags::ASYNC;
            finish_popped_return(cx, done, promise)
        }
        _ => {
            let value = cx.heap.vm.registers[frame.base as usize + insn.a as usize];
            suspend::await_value(cx, value)?;
            let record = *cx
                .heap
                .vm
                .active
                .last()
                .expect("a running async activation");
            suspend::save_frame(cx, frame, unit, pc as u32, record, suspend::AWAIT);
            finish_return(cx, Value::UNDEFINED)
        }
    }
}

/// [`finish_return`] for the loop, in `unit` before `pc`.
#[inline(never)]
fn return_slow(cx: &mut Cx<'_>, value: Value, unit: &CodeUnit, pc: usize) -> Returned {
    finish_return(cx, value).unwrap_or_else(|Throw(thrown)| unwind(cx, thrown, unit, pc))
}

/// Pops the returning frame (and the frames a tail call returns through),
/// applies a constructor's receiver rule and hands the caller's completion
/// to the dispatch loop, which restores the root range before writing it.
#[inline]
fn finish_return(cx: &mut Cx<'_>, value: Value) -> Result<Returned, Throw> {
    let done = cx.heap.vm.frames.pop().expect("a frame");
    finish_popped_return(cx, done, value)
}

/// A return already detached by the loop; uncommon receiver and tail rules
/// consume it without looking up or popping the same frame again.
#[inline(never)]
fn finish_popped_return(
    cx: &mut Cx<'_>,
    mut done: Frame,
    mut value: Value,
) -> Result<Returned, Throw> {
    loop {
        if done.flags & frame_flags::ASYNC != 0 {
            cx.heap.vm.frames.push(done);
            return finish_async(cx, Ok(value));
        }
        if done.flags & frame_flags::CONSTRUCT != 0 {
            learn_receiver_size(cx, &done);
            if value.as_object().is_none() {
                value = cx.heap.vm.registers[done.base as usize];
            }
        }
        if done.flags & frame_flags::ENTRY != 0 {
            return Ok(Returned::Exit(Ok(value)));
        }
        if done.flags & frame_flags::WALK != 0 {
            return walk::returned(cx, value);
        }
        if done.flags & frame_flags::TAIL != 0 {
            done = cx.heap.vm.frames.pop().expect("a tail caller");
            continue;
        }
        return Ok(Returned::Resume(Resume {
            pc: done.return_pc,
            dst: done.return_dst,
            value,
        }));
    }
}

/// The body of an async function that never suspended completed with
/// `outcome`: its frame, on top, returns a promise settled with it. An error
/// (no room for the promise, or an interrupt) leaves the frame there.
#[inline(never)]
fn finish_async(cx: &mut Cx<'_>, outcome: Result<Value, Throw>) -> Result<Returned, Throw> {
    use super::jobs;
    let (Ok(value) | Err(Throw(value))) = outcome;
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(value);
    let prototype = cx.realm.intrinsic(Intrinsic::PromisePrototype);
    let promise = match jobs::new_promise(cx, prototype) {
        Ok(promise) => promise,
        Err(throw) => {
            cx.heap.roots().truncate(mark);
            return Err(throw);
        }
    };
    cx.heap.roots().push(Value::object(promise));
    // Settling can run code (a `then` getter): the body has returned by then,
    // and its caller is at its call.
    let mut done = cx.heap.vm.frames.pop().expect("the async frame");
    let settled = if outcome.is_ok() {
        let outer = core::mem::replace(&mut cx.site_pc, done.return_pc);
        let settled = jobs::resolve_promise(cx, promise, value);
        cx.site_pc = outer;
        settled
    } else {
        jobs::reject_promise(cx, promise, value);
        Ok(())
    };
    cx.heap.roots().truncate(mark);
    if let Err(throw) = settled {
        cx.heap.vm.frames.push(done);
        return Err(throw);
    }
    done.flags &= !frame_flags::ASYNC;
    finish_popped_return(cx, done, Value::object(promise))
}

/// `i * j` unless it overflows or is `-0`.
#[inline]
fn mul_int(i: i32, j: i32) -> Option<Value> {
    let product = i.checked_mul(j)?;
    if product == 0 && (i < 0 || j < 0) {
        return None;
    }
    Some(Value::int32(product))
}

/// `i % j` for a non-negative dividend and positive divisor.
#[inline]
fn mod_int(i: i32, j: i32) -> Option<Value> {
    if i >= 0 && j > 0 {
        Some(Value::int32(i % j))
    } else {
        None
    }
}
