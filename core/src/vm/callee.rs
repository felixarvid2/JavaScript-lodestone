//! What the script calls a value that turned out not to be callable, for the
//! message of the `TypeError`: `menu.open is not a function`.
//!
//! The name is read back from the bytecode when the error is made, so a call
//! that works costs nothing.

use alloc::{format, string::String};

use super::{Cx, property::key_text, wording};
use crate::{
    Value,
    bytecode::{Format, Insn, Opcode},
};

/// The longest chain `a.b.c` that is spelled out.
const MAX_LINKS: usize = 4;

/// The message for the call at `pc` of the running function: with the name of
/// the callee when it is a variable of the global scope or a property, else
/// `not a function`. On a page the name is how the source calls it, where
/// its text is known.
#[cold]
#[inline(never)]
pub(super) fn message(cx: &Cx<'_>, pc: usize, function: Value) -> String {
    match named(cx, pc) {
        Some(name) => format!("{name} is not a function"),
        None if wording::browser(cx) => {
            format!("{} is not a function", wording::typed(cx, function))
        }
        None => "not a function".into(),
    }
}

/// What the script calls the callee of the call or construction at `pc`.
pub(super) fn named(cx: &Cx<'_>, pc: usize) -> Option<String> {
    if wording::browser(cx)
        && let Some(name) = wording::called(cx, pc)
    {
        return Some(name);
    }
    (cx.heap.vm.frames.last()).and_then(|frame| {
        let code = &cx.unit(frame.unit).code;
        let call = code.get(pc)?;
        let callee = match call.op {
            Opcode::Call
            | Opcode::TailCall
            | Opcode::CallSpread
            | Opcode::New
            | Opcode::NewSpread => call.b,
            Opcode::CallMethod | Opcode::TailCallMethod => call.b.checked_add(1)?,
            _ => return None,
        };
        name(cx, code, callee, pc, MAX_LINKS)
    })
}

/// The name of what `register` holds before the instruction at `before`.
fn name(cx: &Cx<'_>, code: &[Insn], register: u8, before: usize, links: usize) -> Option<String> {
    let at = (0..before).rev().find(|&i| may_write(&code[i], register))?;
    let insn = code[at];
    if skipped(code, at, before) {
        return None;
    }
    match insn.op {
        Opcode::GetGlobal | Opcode::GetGlobalOrUndefined => Some(key_text(cx.heap, insn.key())),
        Opcode::GetField => {
            let key = key_text(cx.heap, insn.key());
            let of = (links > 1)
                .then(|| name(cx, code, insn.b, at, links - 1))
                .flatten();
            Some(match of {
                Some(of) => format!("{of}.{key}"),
                None => format!("(intermediate value).{key}"),
            })
        }
        // The second move of a pair is also there by itself.
        Opcode::Mov | Opcode::MovMov => name(cx, code, insn.b, at, links),
        _ => None,
    }
}

/// Whether `insn` may write `register`. Only the reads and moves [`name`]
/// understands say exactly what they write; of the others this errs to `true`.
fn may_write(insn: &Insn, register: u8) -> bool {
    match insn.op {
        Opcode::Mov
        | Opcode::MovMov
        | Opcode::GetField
        | Opcode::GetGlobal
        | Opcode::GetGlobalOrUndefined
        | Opcode::GetElem
        | Opcode::LoadInt
        | Opcode::LoadConst
        | Opcode::LoadUndefined
        | Opcode::LoadNull
        | Opcode::LoadTrue
        | Opcode::LoadFalse
        | Opcode::LoadCaptured
        | Opcode::LoadCell => insn.a == register,
        // These read all their registers.
        Opcode::SetField
        | Opcode::SetElem
        | Opcode::DefineField
        | Opcode::DefineElem
        | Opcode::StoreCaptured
        | Opcode::StoreCell
        | Opcode::SetGlobal
        | Opcode::CheckInit
        | Opcode::CheckCellInit => false,
        _ => match insn.op.format() {
            Format::None | Format::Key | Format::Jump => false,
            // The callee and what is above it are free after the call.
            Format::Call | Format::DirectEval => insn.a == register || insn.b <= register,
            Format::AJump | Format::ABJump | Format::AShortJump => insn.a == register,
            // An iteration record takes three registers.
            Format::ABInt | Format::AB | Format::A => {
                (insn.a..=insn.a.saturating_add(3)).contains(&register) || insn.b == register
            }
            _ => insn.a == register || insn.b == register || insn.c == register,
        },
    }
}

/// Whether a jump from elsewhere leads between `at` and `before`: then what
/// `at` wrote may not be what is there.
fn skipped(code: &[Insn], at: usize, before: usize) -> bool {
    code.iter().enumerate().any(|(i, insn)| {
        let jumps = matches!(
            insn.op.format(),
            Format::Jump | Format::AJump | Format::ABJump | Format::AShortJump
        );
        jumps && !(at..before).contains(&i) && (at + 1..=before).contains(&(insn.imm as usize))
    })
}
