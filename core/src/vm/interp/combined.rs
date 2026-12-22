//! The instructions the loop runs together: `heap[(x + k) >> s]`,
//! `(a + b) | 0` and `x / k`, in one dispatch instead of two or three.
//!
//! The lowering marks the first of them and leaves the rest in place. Each
//! function here runs as many as it can without a conversion, a throw or a
//! JavaScript call, writes the result of each to its register, and returns
//! how many it ran. The loop runs the next one as usual, so errors keep their
//! position and a jump may land on any of them.

use super::{Cx, Throw, Window, add_at, arith_slow, divide_numbers, typed};
use crate::bytecode::{Insn, Opcode};
use crate::heap::arena::Arena;
use crate::heap::object::{Internal, ObjectHeader, ObjectKind};
use crate::heap::values::ValueHeap;
use crate::value::Value;
use crate::vm::number;

/// A combined instruction and the two after it.
pub(super) type Group = [Insn; 3];

/// The index an element access is at: `(x + k) >> s`, `x >> s` or `x + k`.
/// Runs `COUNT` instructions, or fewer when the operand is not an int32.
#[inline(always)]
fn index<const ADD: bool, const SHIFT: bool>(
    registers: &mut Window,
    group: &Group,
) -> Result<u32, usize> {
    let mut at = 0;
    let mut value = registers[group[0].b as usize].as_int32().ok_or(0usize)?;
    if ADD {
        value = value.checked_add(group[0].int()).ok_or(0usize)?;
        registers[group[0].a as usize] = Value::int32(value);
        at += 1;
    }
    if SHIFT {
        value = value.wrapping_shr(group[at].imm);
        registers[group[at].a as usize] = Value::int32(value);
        at += 1;
    }
    u32::try_from(value).map_err(|_| at)
}

/// The access of a [`Group`] of `ADD` and `SHIFT`.
#[inline(always)]
const fn access<const ADD: bool, const SHIFT: bool>() -> usize {
    ADD as usize + SHIFT as usize
}

#[inline(never)]
pub(super) fn get<const ADD: bool, const SHIFT: bool>(
    objects: &Arena<ObjectHeader>,
    internals: &Arena<Internal>,
    values: &ValueHeap,
    registers: &mut Window,
    group: &Group,
) -> usize {
    let index = match index::<ADD, SHIFT>(registers, group) {
        Ok(index) => index,
        Err(ran) => return ran,
    };
    let at = access::<ADD, SHIFT>();
    let read = group[at];
    let Some(object) = registers[read.b as usize].as_object() else {
        return at;
    };
    let header = objects.get(object.index());
    let element = if header.kind == ObjectKind::TypedArray {
        typed::fast_get(internals, header.payload, index)
    } else {
        dense(header, values, index)
    };
    let Some(element) = element else {
        return at;
    };
    registers[read.a as usize] = element;
    at + 1
}

/// The element `index` of an object with dense elements.
#[inline(always)]
fn dense(header: &ObjectHeader, values: &ValueHeap, index: u32) -> Option<Value> {
    let elements = header.elements();
    if index >= elements.len || (header.kind == ObjectKind::Array && index >= header.payload) {
        return None;
    }
    let element = values.get(elements, index);
    (!element.is_empty()).then_some(element)
}

#[inline(never)]
pub(super) fn set<const ADD: bool>(
    objects: &Arena<ObjectHeader>,
    internals: &mut Arena<Internal>,
    values: &mut ValueHeap,
    registers: &mut Window,
    group: &Group,
) -> usize {
    let index = match index::<ADD, true>(registers, group) {
        Ok(index) => index,
        Err(ran) => return ran,
    };
    let at = access::<ADD, true>();
    let write = group[at];
    let Some(object) = registers[write.a as usize].as_object() else {
        return at;
    };
    let value = registers[write.c as usize];
    let header = objects.get(object.index());
    let done = if header.kind == ObjectKind::TypedArray {
        typed::fast_set(internals, header.payload, index, value)
    } else if matches!(header.kind, ObjectKind::Array | ObjectKind::Ordinary)
        && dense(header, values, index).is_some()
    {
        values.set(header.elements(), index, value);
        true
    } else {
        false
    };
    at + usize::from(done)
}

/// The result of the first instruction alone, when the loop could run none
/// of them together.
#[inline(never)]
pub(super) fn first(cx: &mut Cx<'_>, insn: Insn, base: usize, pc: usize) -> Result<Value, Throw> {
    let register = |index: u8| cx.heap.vm.registers[base + index as usize];
    let immediate = Value::int32(insn.int());
    match insn.op {
        Opcode::LoadDiv => Ok(immediate),
        Opcode::SarGet | Opcode::SarSet => {
            arith_slow(cx, Opcode::SarI, register(insn.b), immediate)
        }
        Opcode::AddToInt => add_at(cx, register(insn.b), register(insn.c), pc),
        _ => add_at(cx, register(insn.b), immediate, pc),
    }
}

/// `(x + y) | 0` for two numbers, `y` a register or an immediate.
#[inline(never)]
pub(super) fn add_to_int(registers: &mut Window, group: &Group) -> usize {
    let x = registers[group[0].b as usize];
    let y = if group[0].op == Opcode::AddToInt {
        registers[group[0].c as usize]
    } else {
        Value::int32(group[0].int())
    };
    if let (Some(i), Some(j)) = (x.as_int32(), y.as_int32())
        && let Some(sum) = i.checked_add(j)
    {
        registers[group[0].a as usize] = Value::int32(sum);
        registers[group[1].a as usize] = Value::int32(sum);
        return 2;
    }
    let (Some(f), Some(g)) = (x.as_f64(), y.as_f64()) else {
        return 0;
    };
    let sum = f + g;
    registers[group[0].a as usize] = Value::number(sum);
    registers[group[1].a as usize] = Value::int32(number::to_int32(sum));
    2
}

/// `x / k`.
#[inline(never)]
pub(super) fn load_divide(registers: &mut Window, group: &Group) -> usize {
    let divisor = group[0].int();
    registers[group[0].a as usize] = Value::int32(divisor);
    let x = registers[group[1].b as usize];
    let quotient = match x.as_int32() {
        // Not for 0 / -k, which is -0.
        Some(int) if divisor > 0 && int % divisor == 0 => Value::int32(int / divisor),
        _ => match x.as_f64() {
            Some(number) => divide_numbers(number, f64::from(divisor)),
            None => return 1,
        },
    };
    registers[group[1].a as usize] = quotient;
    2
}
