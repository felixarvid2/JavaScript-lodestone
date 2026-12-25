//! Object environments (`with` statements and the variable objects of
//! functions with a sloppy direct `eval`) and direct `eval` itself.
//!
//! Only functions that contain `with` or a direct `eval`, and the functions
//! nested in them, run these forms. A name such a scope can capture is
//! looked up with [`Opcode::HasBinding`] in each object environment on the
//! way to its static binding, innermost first.

use super::{Cx, Frame, Throw, error, ops, property};
use crate::bytecode::opcode::EVAL_SPREAD;
use crate::bytecode::{Capture, CodeUnit, Insn, Opcode};
use crate::runtime::WellKnown;
use crate::vm::compile::CompileKind;
use crate::{Intrinsic, ObjectId, ObjectKind, PropertyKey, ScopeId, Value};

/// The slots a variable object starts with.
const VAR_OBJECT_SLOTS: u32 = 4;

fn reg(cx: &Cx<'_>, frame: &Frame, register: u8) -> Value {
    cx.heap.vm.registers[frame.base as usize + register as usize]
}

fn set_reg(cx: &mut Cx<'_>, frame: &Frame, register: u8, value: Value) {
    cx.heap.vm.registers[frame.base as usize + register as usize] = value;
}

fn cell(value: Value) -> ScopeId {
    ScopeId(value.as_object().expect("a cell").index())
}

/// The environment object in `register`: it stays there while the operation
/// runs, which roots it.
fn environment(cx: &Cx<'_>, frame: &Frame, register: u8) -> ObjectId {
    reg(cx, frame, register)
        .as_object()
        .expect("an environment object")
}

#[inline(never)]
pub(super) fn environment_op(cx: &mut Cx<'_>, frame: &Frame, insn: Insn) -> Result<(), Throw> {
    match insn.op {
        Opcode::HasBinding => {
            let object = environment(cx, frame, insn.b);
            let found = has_binding(cx, object, insn.key(), insn.c != 0)?;
            set_reg(cx, frame, insn.a, Value::bool(found));
        }
        Opcode::DeleteBinding => {
            let object = environment(cx, frame, insn.b);
            let deleted = super::object::delete(cx, object, insn.key())?;
            set_reg(cx, frame, insn.a, Value::bool(deleted));
        }
        Opcode::NewVarObject => {
            let object = cx
                .heap
                .alloc_object(ObjectKind::Ordinary, None, VAR_OBJECT_SLOTS)
                .map_err(|error| error::heap_error(cx, error))?;
            set_reg(cx, frame, insn.a, Value::object(object));
        }
        Opcode::DefineVar => {
            let object = environment(cx, frame, insn.a);
            let value = reg(cx, frame, insn.b);
            // A `var` without a function keeps the binding an earlier
            // `eval` made.
            if insn.c == 0 || cx.heap.lookup_own(object, insn.key()).is_none() {
                property::define(cx, object, insn.key(), value)?;
            }
        }
        _ => unreachable!("{} is not an environment form", insn.op.name()),
    }
    Ok(())
}

/// `HasBinding(name)` of an object environment record; `with` environments
/// consult `Symbol.unscopables`.
fn has_binding(
    cx: &mut Cx<'_>,
    object: ObjectId,
    key: PropertyKey,
    with: bool,
) -> Result<bool, Throw> {
    if !property::has(cx, object, key)? {
        return Ok(false);
    }
    if !with {
        return Ok(true);
    }
    let unscopables = WellKnown::key(cx.realm.symbols.unscopables);
    let unscopables = property::get_value(cx, object, unscopables)?;
    if unscopables.as_object().is_none() {
        return Ok(true);
    }
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(unscopables);
    let blocked = property::get(cx, unscopables, key);
    cx.heap.roots().truncate(mark);
    Ok(!ops::to_boolean(cx.heap, blocked?))
}

/// `DirectEval`: when the callee is `%eval%`, evaluates the argument in the
/// call site's scope and writes the completion value to `a`. Returns whether
/// it did; otherwise the ordinary call that follows the instruction, at
/// `next`, runs.
#[cold]
#[inline(never)]
pub(super) fn direct_eval(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    insn: Insn,
    next: usize,
) -> Result<bool, Throw> {
    let eval = Value::object(cx.realm.intrinsic(Intrinsic::Eval));
    if reg(cx, frame, insn.b) != eval {
        return Ok(false);
    }
    let argument = if insn.imm & EVAL_SPREAD != 0 {
        // The array a spread call builds is dense and unobservable.
        let array = reg(cx, frame, insn.b + 2);
        property::get(cx, array, PropertyKey::index(0).expect("an index"))?
    } else if insn.c == 0 {
        Value::UNDEFINED
    } else {
        reg(cx, frame, insn.b + 1)
    };
    let source = super::compile::code_for_eval(cx, argument)?;
    let Some((source, string)) = source.and_then(|s| Some((s, s.as_string()?))) else {
        set_reg(cx, frame, insn.a, argument);
        return Ok(true);
    };
    let units = ops::units(cx.heap, string);
    let environment = &unit.eval_environments()[(insn.imm & 0xffff) as usize];
    let mark = cx.heap.roots().mark();
    cx.heap.roots().push(source);
    // The backtrace places this frame at the call; `eval` itself is not
    // listed, as in QuickJS.
    cx.heap.vm.natives.push(super::NativeSite {
        depth: cx.heap.vm.frames.len() as u32,
        pc: next as u32 - 1,
        callee: Value::UNDEFINED,
    });
    let result = evaluate(cx, frame, unit, environment, source, &units);
    cx.heap.vm.natives.pop();
    cx.heap.roots().truncate(mark);
    set_reg(cx, frame, insn.a, result?);
    Ok(true)
}

fn evaluate(
    cx: &mut Cx<'_>,
    frame: &Frame,
    unit: &CodeUnit,
    environment: &crate::bytecode::EvalEnvironment,
    text: Value,
    source: &[u16],
) -> Result<Value, Throw> {
    super::compile::may_compile(cx, &[], text, true)?;
    let function =
        super::compile::compile(cx, source, CompileKind::DirectEval(&environment.descriptor))?;
    cx.heap.roots().push(Value::object(function));
    let bytecode = cx
        .heap
        .function_bytecode(function)
        .expect("a bytecode function");
    let count = cx.unit(cx.heap.bytecode_unit(bytecode)).captures.len();
    if count > 0 {
        // The caller's bindings come first, in the descriptor's order; the
        // code's own globals follow and have no cell.
        let scope = cx
            .heap
            .alloc_scope(None, count as u32)
            .map_err(|error| error::heap_error(cx, error))?;
        for (slot, capture) in environment.captures.iter().take(count).enumerate() {
            let value = captured(cx, frame, unit, *capture);
            cx.heap.scope_set(scope, 0, slot as u32, value);
        }
        cx.heap.set_function_scope(function, scope);
    }
    super::call(cx, Value::object(function), Value::UNDEFINED, &[])
}

/// The cell `capture` names in `frame`.
pub(super) fn captured(cx: &Cx<'_>, frame: &Frame, unit: &CodeUnit, capture: Capture) -> Value {
    match capture {
        Capture::None => Value::UNDEFINED,
        Capture::Register(register) => {
            cx.heap.vm.registers[frame.base as usize + register as usize]
        }
        Capture::Slot(slot) => {
            let spill = cx.heap.vm.registers[frame.base as usize + unit.spill_register as usize];
            cx.heap.scope_get(cell(spill), 0, u32::from(slot))
        }
        Capture::Outer(outer) => {
            let captures = cx.heap.function_scope(frame.function).expect("captures");
            cx.heap.scope_get(captures, 0, u32::from(outer))
        }
    }
}
