//! The publication validator: run once per code unit, so the main loop can
//! index registers, constants, children and targets without further checks.
//! Validation failures are internal errors of the lowering. Publication
//! can additionally fail to reserve the runtime storage for a valid unit.

use alloc::vec::Vec;
use core::cmp::Reverse;
use core::fmt;

use super::{Capture, CodeUnit, Format, Handler, NO_SPILL, Opcode, flags};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidateErrorKind {
    /// Publication could not reserve storage for the code or its caches.
    OutOfMemory,
    EmptyCode,
    /// A read-only operand names an absent string or a runtime-local symbol.
    #[cfg(feature = "static-code")]
    ImageKey(u32),
    /// The last instruction falls through past the end of the code.
    FallsOffEnd,
    /// `register_count` is below `1 + parameters + locals`.
    LayoutOverflow,
    Register(u32),
    WideRegister(u32),
    /// A call's callee, receiver or arguments reach past `register_count`.
    CallWindow,
    /// The element range of `NewArray` reaches past `register_count`.
    RegisterRange,
    Target(u32),
    Constant(u32),
    Child(u32),
    /// A child id that is not yet published.
    UnpublishedChild(u32),
    Capture(u32),
    /// A child captures a register this unit does not have.
    ChildCapture(u32),
    /// `start < end <= code.len()` does not hold.
    HandlerRange,
    /// Two handler ranges overlap without nesting, or an enclosing handler
    /// precedes one nested in it.
    HandlerNesting,
    /// The position table is out of `pc` order or names a `pc` past the
    /// code.
    LineTable,
    /// An arrow function marked as a constructor.
    Flags,
    /// A cache site at or past the unit's `ic_count`.
    Site(u32),
    /// A spill access that does not name the unit's spill register and one
    /// of its slots.
    Spill,
    /// A direct `eval` without its environment or the call it stands for, or
    /// an environment that captures a register or slot the unit lacks.
    EvalEnvironment(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidateError {
    /// The instruction or handler index the error is at, when there is one.
    pub at: Option<u32>,
    pub kind: ValidateErrorKind,
}

impl fmt::Display for ValidateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.kind == ValidateErrorKind::OutOfMemory {
            return f.write_str("out of memory");
        }
        write!(f, "invalid code unit: {:?}", self.kind)?;
        if let Some(at) = self.at {
            write!(f, " at {at}")?;
        }
        Ok(())
    }
}

impl core::error::Error for ValidateError {}

fn fail<T>(at: Option<u32>, kind: ValidateErrorKind) -> Result<T, ValidateError> {
    Err(ValidateError { at, kind })
}

/// Checks every operand of `unit`. `published` finds the units already in
/// the store; children must be among them.
pub fn validate<'a>(
    unit: &CodeUnit,
    published: &dyn Fn(super::CodeUnitId) -> Option<&'a CodeUnit>,
) -> Result<(), ValidateError> {
    use ValidateErrorKind as E;
    let len = unit.code.len() as u32;
    let registers = unit.register_count as u32;
    let Some(last) = unit.code.last() else {
        return fail(None, E::EmptyCode);
    };
    if !last.op.is_terminator() {
        return fail(Some(len - 1), E::FallsOffEnd);
    }
    if unit.temp_base() > registers {
        return fail(None, E::LayoutOverflow);
    }
    if unit.has(flags::ARROW) && unit.has(flags::CONSTRUCTOR) {
        return fail(None, E::Flags);
    }
    let positions = unit.positions();
    if positions.windows(2).any(|pair| pair[0].pc >= pair[1].pc)
        || positions
            .last()
            .is_some_and(|last| last.pc as usize >= unit.code.len())
    {
        return fail(None, E::LineTable);
    }
    let readable = |capture: &Capture| match *capture {
        Capture::None => true,
        Capture::Register(r) => (r as u32) < registers,
        Capture::Outer(i) => (i as usize) < unit.captures.len(),
        Capture::Slot(i) => unit.spill_register != NO_SPILL && i < unit.spill_slots,
    };
    for (index, &child) in unit.children.iter().enumerate() {
        let Some(child_unit) = published(child) else {
            return fail(Some(index as u32), E::UnpublishedChild(child.0));
        };
        if let Some(Capture::Register(r) | Capture::Outer(r) | Capture::Slot(r)) = child_unit
            .captures
            .iter()
            .find(|capture| !readable(capture))
        {
            return fail(Some(index as u32), E::ChildCapture(u32::from(*r)));
        }
    }
    for (index, environment) in unit.eval_environments().iter().enumerate() {
        if !environment.captures.iter().all(readable) {
            return fail(None, E::EvalEnvironment(index as u32));
        }
    }

    for (pc, insn) in unit.code.iter().enumerate() {
        let at = Some(pc as u32);
        let register = |r: u8| {
            if (r as u32) < registers {
                Ok(())
            } else {
                fail(at, E::Register(r as u32))
            }
        };
        let target = |t: u32| {
            if t < len {
                Ok(())
            } else {
                fail(at, E::Target(t))
            }
        };
        match insn.op.format() {
            Format::None | Format::Key => {}
            Format::A | Format::AInt | Format::AKey | Format::ACount => {
                register(insn.a)?;
            }
            Format::ACapture => {
                register(insn.a)?;
                if insn.imm as usize >= unit.captures.len() {
                    return fail(at, E::Capture(insn.imm));
                }
            }
            Format::AB | Format::ABInt | Format::ABKey => {
                register(insn.a)?;
                register(insn.b)?;
            }
            Format::ABCD => {
                register(insn.a)?;
                register(insn.b)?;
                register(insn.c)?;
                match u8::try_from(insn.imm) {
                    Ok(fourth) => register(fourth)?,
                    Err(_) => return fail(at, E::WideRegister(insn.imm)),
                }
            }
            Format::ABC => {
                register(insn.a)?;
                register(insn.b)?;
                register(insn.c)?;
            }
            Format::AConst => {
                register(insn.a)?;
                // A regular expression reads its source and its flags.
                let count = match insn.op {
                    Opcode::NewRegExp => 2,
                    _ => 1,
                };
                if u64::from(insn.imm) + count > u64::from(unit.constant_count) {
                    return fail(at, E::Constant(insn.imm));
                }
            }
            Format::ABRange => {
                register(insn.a)?;
                if insn.imm > 0 && insn.b as u64 + insn.imm as u64 > registers as u64 {
                    return fail(at, E::RegisterRange);
                }
            }
            Format::AConstRange => {
                register(insn.a)?;
                let count = u16::from_le_bytes([insn.b, insn.c]);
                if u64::from(insn.imm) + u64::from(count) > u64::from(unit.constant_count) {
                    return fail(at, E::Constant(insn.imm));
                }
            }
            Format::AChild => {
                register(insn.a)?;
                if insn.imm as usize >= unit.children.len() {
                    return fail(at, E::Child(insn.imm));
                }
            }
            Format::Call => {
                register(insn.a)?;
                // Call and TailCall: callee, arguments. The others: receiver
                // or callee, then callee or new.target, then arguments.
                let operands = match insn.op {
                    Opcode::Call | Opcode::TailCall => 1,
                    Opcode::CallSpread | Opcode::NewSpread => 3,
                    _ => 2,
                };
                if insn.b as u32 + operands + insn.c as u32 > registers {
                    return fail(at, E::CallWindow);
                }
            }
            Format::Jump => target(insn.imm)?,
            Format::AJump | Format::AShortJump => {
                register(insn.a)?;
                target(insn.imm)?;
            }
            Format::ABJump => {
                register(insn.a)?;
                register(insn.b)?;
                target(insn.imm)?;
            }
            Format::AWide => {
                register(insn.a)?;
                if insn.imm >= registers {
                    return fail(at, E::WideRegister(insn.imm));
                }
            }
            Format::DirectEval => {
                register(insn.a)?;
                let spread = insn.imm & super::opcode::EVAL_SPREAD != 0;
                let operands = if spread { 3 } else { 1 + insn.c as u32 };
                if insn.b as u32 + operands > registers {
                    return fail(at, E::CallWindow);
                }
                let environment = insn.imm & !super::opcode::EVAL_SPREAD;
                let environments = unit.eval_environments().len();
                // It skips the call after it.
                let call = unit.code.get(pc + 1).is_some_and(|next| {
                    matches!(next.op, Opcode::Call | Opcode::CallSpread)
                        && (next.a, next.b) == (insn.a, insn.b)
                });
                if environment as usize >= environments || !call {
                    return fail(at, E::EvalEnvironment(environment));
                }
            }
        }
        if insn.op == Opcode::FinishObjectLit
            && !unit
                .code
                .get(insn.imm as usize)
                .is_some_and(|creator| creator.op == Opcode::NewObjectLit && creator.a == insn.a)
        {
            return fail(at, E::Target(insn.imm));
        }
        // A spill access names the unit's spill register and one of its slots.
        if matches!(
            insn.op,
            Opcode::LoadSlot | Opcode::StoreSlot | Opcode::NewSpill
        ) {
            let spill = if insn.op == Opcode::NewSpill {
                insn.a
            } else {
                insn.b
            };
            let slot = if insn.op == Opcode::NewSpill {
                u32::from(unit.spill_slots).saturating_sub(1)
            } else {
                insn.imm
            };
            if unit.spill_register == NO_SPILL
                || u16::from(spill) != unit.spill_register
                || (insn.op != Opcode::NewSpill && slot >= u32::from(unit.spill_slots))
                || (insn.op == Opcode::NewSpill && insn.imm != u32::from(unit.spill_slots))
            {
                return fail(at, E::Spill);
            }
        }
        if let Some(site) = insn.site()
            && site >= unit.ic_count
        {
            return fail(at, E::Site(site));
        }
    }

    let handlers = unit.handlers();
    for (index, handler) in handlers.iter().enumerate() {
        let at = Some(index as u32);
        if handler.start >= handler.end || handler.end > len {
            return fail(at, E::HandlerRange);
        }
        if handler.target >= len {
            return fail(at, E::Target(handler.target));
        }
        if handler.register as u32 >= registers {
            return fail(at, E::Register(handler.register as u32));
        }
    }
    match misnested(handlers) {
        Some(index) => fail(Some(index as u32), E::HandlerNesting),
        None => Ok(()),
    }
}

/// An entry that a later one overlaps without enclosing it. Lookup takes the
/// first covering entry, so an entry may only be followed by entries that
/// are disjoint from it or enclose it.
fn misnested(handlers: &[Handler]) -> Option<usize> {
    if handlers.len() < 2 {
        return None;
    }
    // By start, the wider and then the later first, so that the ranges still
    // open at an entry's start enclose each other.
    let mut order: Vec<usize> = (0..handlers.len()).collect();
    order.sort_unstable_by_key(|&index| {
        let handler = &handlers[index];
        (handler.start, Reverse(handler.end), Reverse(index))
    });
    let mut open: Vec<usize> = Vec::new();
    for index in order {
        let handler = &handlers[index];
        while open
            .last()
            .is_some_and(|&outer| handlers[outer].end <= handler.start)
        {
            open.pop();
        }
        if let Some(&outer) = open.last()
            && (handlers[outer].end < handler.end || outer < index)
        {
            return Some(outer.min(index));
        }
        open.push(index);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misnested_agrees_with_comparing_every_pair() {
        let mut state = 1_u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % below
        };
        let (mut good, mut bad) = (0, 0);
        for _ in 0..20_000 {
            let handlers: Vec<Handler> = (0..random(5))
                .map(|_| {
                    let start = random(6);
                    Handler {
                        start,
                        end: start + 1 + random(6),
                        target: 0,
                        register: 0,
                    }
                })
                .collect();
            let pairwise = handlers.iter().enumerate().all(|(index, handler)| {
                handlers[index + 1..].iter().all(|later| {
                    let disjoint = later.end <= handler.start || handler.end <= later.start;
                    disjoint || (later.start <= handler.start && handler.end <= later.end)
                })
            });
            assert_eq!(misnested(&handlers).is_none(), pairwise);
            if pairwise {
                good += 1;
            } else {
                bad += 1;
            }
        }
        assert!(good > 1_000 && bad > 1_000);
    }
}
