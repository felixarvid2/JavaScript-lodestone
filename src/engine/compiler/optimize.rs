//! Bounded local rewrites and their QuickJS source-observation projection.
//!
//! These passes preserve instruction slots. The late-throw source projection
//! must run before branch folding: it simulates QuickJS's ordered label walks,
//! including its ten-goto cycle workaround, rather than a fixed-point analysis.
//! No optional un-converged facts are consumed by required stack validation.

use crate::engine::api::error::{Error, ErrorKind};
use crate::engine::code::bytecode::Instruction;
use crate::source::SourceOffset;

/// QuickJS `resolve_labels` folds this deliberately narrow constant set before
/// `compute_stack_size`. Keep instruction slots stable with Nops so existing
/// IR-index jump remapping and debug PCs remain valid.
pub(super) fn fold_quickjs_constant_branches(code: &mut [Instruction]) {
    // Most functions contain no foldable constant/conditional pair. Materialize
    // the original entry map only when the first such pair needs it, before any
    // rewrite; subsequent folds must use those same original structural entries.
    let mut entries = None;

    for pc in 0..code.len().saturating_sub(1) {
        let truthy = match code[pc] {
            Instruction::Undefined | Instruction::Null | Instruction::PushFalse => false,
            Instruction::PushTrue => true,
            Instruction::PushI32(value) => value != 0,
            _ => continue,
        };
        let effects = code[pc].potential_effects();
        if effects.may_call_js
            || effects.javascript_exception
                != crate::engine::code::instruction::JsExceptionEffect::None
            || effects.may_allocate
        {
            continue;
        }
        let (branch_on_true, target) = match code[pc + 1] {
            Instruction::IfFalse(target) => (false, target),
            Instruction::IfTrue(target) => (true, target),
            _ => continue,
        };
        // A hostile or hand-built control-flow edge may enter the conditional
        // without executing its adjacent constant. Preserve that independent
        // entry, including when it was named by a branch folded earlier here.
        let entries =
            entries.get_or_insert_with(|| crate::engine::compiler::flow::block_entries(code));
        if entries[pc + 1] {
            continue;
        }
        code[pc] = if truthy == branch_on_true {
            Instruction::Goto(target)
        } else {
            Instruction::Nop
        };
        code[pc + 1] = Instruction::Nop;
    }
}

/// Where a value of known truth ends up after a jump to an instruction.
#[derive(Debug, PartialEq, Eq)]
enum Threaded {
    /// Only its truth mattered: the code goes on here without it.
    Consumed(u32),
    /// The code here needs the value itself.
    Kept(u32),
}

/// Follows a value on top of the stack, whose truth is `truth`, from `target`
/// through jumps and through tests of nothing but that truth.
fn follow_truth(code: &[Instruction], target: u32, mut truth: bool) -> Threaded {
    /// More than any source nests in practice; stops at a cycle of gotos.
    const STEPS: usize = 32;
    let mut at = target;
    let mut kept = Some(target);
    for _ in 0..STEPS {
        // `Not` replaces the value, so what follows cannot be jumped to.
        let untouched = kept.is_some();
        match code.get(at as usize) {
            Some(Instruction::Nop) => at += 1,
            Some(&Instruction::Goto(next)) => at = next,
            Some(Instruction::Not) => {
                truth = !truth;
                kept = None;
                at += 1;
                continue;
            }
            Some(Instruction::Drop) => return Threaded::Consumed(at + 1),
            Some(&Instruction::IfTrue(next)) => {
                return Threaded::Consumed(if truth { next } else { at + 1 });
            }
            Some(&Instruction::IfFalse(next)) => {
                return Threaded::Consumed(if truth { at + 1 } else { next });
            }
            Some(Instruction::Dup) => {
                let taken = match code.get(at as usize + 1) {
                    Some(&Instruction::IfTrue(next)) => (truth, next),
                    Some(&Instruction::IfFalse(next)) => (!truth, next),
                    _ => break,
                };
                match taken {
                    (true, next) => at = next,
                    (false, _) => at += 2,
                }
            }
            _ => break,
        }
        if untouched {
            kept = Some(at);
        }
    }
    Threaded::Kept(kept.unwrap_or(target))
}

/// The jump targets of the code, found when first asked for.
struct Labels(Vec<bool>);

impl Labels {
    fn has(&mut self, code: &[Instruction], pc: usize) -> bool {
        if self.0.is_empty() {
            self.0.resize(code.len(), false);
            for instruction in code {
                if let Some(target) = instruction.control_effect().target() {
                    self.add(target);
                }
            }
        }
        self.0.get(pc).is_none_or(|&label| label)
    }

    fn add(&mut self, target: u32) {
        if let Some(label) = self.0.get_mut(target as usize) {
            *label = true;
        }
    }
}

fn follow_nops(code: &[Instruction], mut at: usize) -> usize {
    while matches!(code.get(at), Some(Instruction::Nop)) {
        at += 1;
    }
    at
}

/// Where a forward jump at `pc` to `target` ends up: past the jumps it leads
/// to, unless they go back. (A loop's back edge stays where it is: the
/// lowering repeats the loop's test there.)
fn settled(code: &[Instruction], pc: usize, target: u32) -> u32 {
    if target as usize <= pc {
        return target;
    }
    let at = follow_nops(code, target as usize);
    match code.get(at) {
        // Settled itself: the pass runs backwards.
        Some(&Instruction::Goto(next)) if next as usize > at => next,
        _ => at as u32,
    }
}

/// Sends the jumps of `a && b`, `a || b`, `c ? x : y` and `a?.b` in a
/// condition to where the condition's own jump would lead: a value that is
/// only tested is not kept, and tested once. Keeps instruction slots, as
/// [`fold_quickjs_constant_branches`] does.
pub(super) fn thread_conditions(code: &mut [Instruction]) {
    use Instruction as I;
    let mut labels = Labels(Vec::new());
    // Backwards: a jump leads forward to one that is already settled.
    for pc in (0..code.len().saturating_sub(1)).rev() {
        let truth = match code[pc] {
            I::Dup => {
                let (when, target) = match code[pc + 1] {
                    I::IfTrue(target) => (true, target),
                    I::IfFalse(target) => (false, target),
                    _ => continue,
                };
                let jump = |target| {
                    if when {
                        I::IfTrue(target)
                    } else {
                        I::IfFalse(target)
                    }
                };
                match follow_truth(code, target, when) {
                    Threaded::Consumed(target)
                        if matches!(code.get(pc + 2), Some(I::Drop))
                            && !labels.has(code, pc + 1)
                            && !labels.has(code, pc + 2) =>
                    {
                        code[pc] = jump(target);
                        code[pc + 1] = I::Nop;
                        code[pc + 2] = I::Nop;
                        labels.add(target);
                    }
                    Threaded::Consumed(_) => {}
                    Threaded::Kept(target) => {
                        code[pc + 1] = jump(target);
                        labels.add(target);
                    }
                }
                continue;
            }
            I::IfTrue(target) | I::IfFalse(target) => {
                let mut target = settled(code, pc, target);
                let mut when = matches!(code[pc], I::IfTrue(_));
                // A jump over a jump.
                if let I::Goto(next) = code[pc + 1]
                    && next as usize > pc
                    && follow_nops(code, pc + 2) == target as usize
                    && !labels.has(code, pc + 1)
                {
                    when = !when;
                    target = next;
                    code[pc + 1] = I::Nop;
                }
                code[pc] = if when {
                    I::IfTrue(target)
                } else {
                    I::IfFalse(target)
                };
                labels.add(target);
                continue;
            }
            I::Goto(target) => {
                let target = settled(code, pc, target);
                code[pc] = I::Goto(target);
                labels.add(target);
                continue;
            }
            I::Undefined | I::Null | I::PushFalse => false,
            I::PushTrue => true,
            I::PushI32(value) => value != 0,
            _ => continue,
        };
        match code[pc + 1] {
            I::Goto(target) => {
                if let Threaded::Consumed(target) = follow_truth(code, target, truth) {
                    code[pc] = I::Goto(target);
                    labels.add(target);
                }
            }
            // The last value of a conditional falls into its test.
            I::IfTrue(_) | I::IfFalse(_) | I::Not | I::Dup | I::Nop => {
                if let Threaded::Consumed(target) = follow_truth(code, pc as u32 + 1, truth) {
                    code[pc] = I::Goto(target);
                    labels.add(target);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn apply_quickjs_late_throw_sites(
    code: &[Instruction],
    pc_sites: &mut [Option<SourceOffset>],
) -> Result<(), Error> {
    if code.len() != pc_sites.len() {
        return Err(Error::internal(
            "lowered instructions and source markers have different lengths",
        ));
    }
    // Without a late throw this projection cannot modify any source marker.
    // The full path also finds malformed targets, which only a bug of the
    // compiler makes, so a debug build takes it for every control target.
    let late = |instruction: &Instruction| {
        matches!(
            instruction,
            Instruction::ThrowReadOnly(_) | Instruction::ThrowRedeclaration(_)
        )
    };
    let control = |instruction: &Instruction| {
        matches!(
            instruction,
            Instruction::Goto(_)
                | Instruction::IfFalse(_)
                | Instruction::IfTrue(_)
                | Instruction::Catch(_)
                | Instruction::Gosub(_)
        )
    };
    let checked = cfg!(any(test, debug_assertions));
    if !code.iter().any(|op| late(op) || checked && control(op)) {
        return Ok(());
    }
    // Maintenance invariant: every new label-bearing instruction or
    // resolve-labels peephole must update this projection and add a pinned
    // fault-stack oracle before that control-flow slice is enabled.
    let label_target = |instruction: &Instruction| -> Result<Option<usize>, Error> {
        let (Instruction::Goto(target)
        | Instruction::IfFalse(target)
        | Instruction::IfTrue(target)
        | Instruction::Catch(target)
        | Instruction::Gosub(target)) = instruction
        else {
            return Ok(None);
        };
        usize::try_from(*target)
            .map(Some)
            .map_err(|_| Error::internal("jump target did not fit usize"))
    };
    let branch_target = |instruction: &Instruction| -> Result<Option<usize>, Error> {
        let (Instruction::Goto(target)
        | Instruction::IfFalse(target)
        | Instruction::IfTrue(target)) = instruction
        else {
            return Ok(None);
        };
        usize::try_from(*target)
            .map(Some)
            .map_err(|_| Error::internal("jump target did not fit usize"))
    };

    // `resolve_scope_var` introduces terminal OP_throw_error only after
    // parsing. QuickJS then performs two relevant linear rewrites.
    // `resolve_variables` first drops source after parser-authored terminals,
    // updating label reference counts for jumps in that dead range.
    // `resolve_labels` recognizes every newly introduced throw as terminal and
    // repeats the walk with one shared, cumulatively updated reference table.
    // Project both passes once for the whole function: per-throw simulation is
    // not equivalent when an earlier throw removes a forward branch reference.
    let mut label_references = vec![0_usize; code.len()];
    let mut has_physical_label = vec![false; code.len()];
    for instruction in code {
        let Some(target) = label_target(instruction)? else {
            continue;
        };
        let references = label_references
            .get_mut(target)
            .ok_or_else(|| Error::internal("jump target is out of bounds"))?;
        *references = references
            .checked_add(1)
            .ok_or_else(|| Error::new(ErrorKind::JsInternal, "out of memory"))?;
        has_physical_label[target] = true;
    }

    let mut survives_first_pass = vec![false; code.len()];
    let mut marker_before_label = vec![None; code.len()];
    let mut index = 0_usize;
    while index < code.len() {
        survives_first_pass[index] = true;
        let parser_terminal = matches!(
            code[index],
            Instruction::Goto(_) | Instruction::Return | Instruction::Throw | Instruction::Ret
        );
        if !parser_terminal {
            index += 1;
            continue;
        }

        let mut dead_index = index + 1;
        let mut final_dead_marker = None;
        while dead_index < code.len() {
            // An upstream OP_label precedes the marker attached to our direct
            // target instruction. A still-referenced label ends this dead
            // range before that authored marker is observed.
            if label_references[dead_index] > 0 {
                break;
            }
            if pc_sites[dead_index].is_some() {
                final_dead_marker = pc_sites[dead_index];
            }
            if let Some(target) = label_target(&code[dead_index])? {
                label_references[target] = label_references[target]
                    .checked_sub(1)
                    .ok_or_else(|| Error::internal("jump label reference count underflow"))?;
            }
            dead_index += 1;
        }
        if dead_index == code.len() {
            break;
        }
        marker_before_label[dead_index] = final_dead_marker;
        index = dead_index;
    }

    let follow_jump_target =
        |initial_target: usize, references: &mut [usize]| -> Result<usize, Error> {
            let initial = initial_target;
            let initial_references = references
                .get_mut(initial)
                .ok_or_else(|| Error::internal("jump target is out of bounds"))?;
            *initial_references = initial_references
                .checked_sub(1)
                .ok_or_else(|| Error::internal("jump label reference count underflow"))?;

            let mut target = initial;
            let mut followed_ten_gotos = true;
            for _ in 0..10 {
                if !survives_first_pass
                    .get(target)
                    .copied()
                    .ok_or_else(|| Error::internal("jump target is out of bounds"))?
                {
                    return Err(Error::internal(
                        "jump target did not survive variable resolution",
                    ));
                }
                let Some(next_target) = branch_target(&code[target])? else {
                    followed_ten_gotos = false;
                    break;
                };
                if !matches!(code[target], Instruction::Goto(_)) {
                    followed_ten_gotos = false;
                    break;
                }
                target = next_target;
            }
            // Preserve QuickJS's cycle workaround after ten chained gotos.
            if followed_ten_gotos {
                target = initial;
            }
            let final_references = references
                .get_mut(target)
                .ok_or_else(|| Error::internal("jump target is out of bounds"))?;
            *final_references = final_references
                .checked_add(1)
                .ok_or_else(|| Error::new(ErrorKind::JsInternal, "out of memory"))?;
            Ok(target)
        };

    let mut current_site = None;
    let mut late_throw_sites = Vec::new();
    index = 0;
    while index < code.len() {
        if !survives_first_pass[index] {
            index += 1;
            continue;
        }
        if marker_before_label[index].is_some() {
            current_site = marker_before_label[index];
        }
        if pc_sites[index].is_some() {
            current_site = pc_sites[index];
        }

        // `resolve_labels` folds the same adjacent constant-condition forms
        // as `fold_quickjs_constant_branches`. A non-taken branch releases its
        // forward label before a following late throw is visited; a taken one
        // becomes a terminal Goto whose target reference remains live.
        let constant_truthy = match code[index] {
            Instruction::Undefined | Instruction::Null | Instruction::PushFalse => Some(false),
            Instruction::PushTrue => Some(true),
            Instruction::PushI32(value) => Some(value != 0),
            _ => None,
        };
        let mut folded_goto = false;
        let mut terminal_tail = index + 1;
        if let Some(truthy) = constant_truthy
            && let Some(conditional_index) = index.checked_add(1)
            && conditional_index < code.len()
            && survives_first_pass[conditional_index]
            // `code_match` skips source markers but never crosses a physical
            // OP_label, even after earlier rewrites reduce its refcount to
            // zero. Direct-target IR therefore needs an immutable label bit;
            // the mutable reference count alone is not an adjacency test.
            && !has_physical_label[conditional_index]
        {
            let branch = match code[conditional_index] {
                Instruction::IfFalse(target) => Some((false, target)),
                Instruction::IfTrue(target) => Some((true, target)),
                _ => None,
            };
            if let Some((branch_on_true, target)) = branch {
                if marker_before_label[conditional_index].is_some() {
                    current_site = marker_before_label[conditional_index];
                }
                if pc_sites[conditional_index].is_some() {
                    current_site = pc_sites[conditional_index];
                }
                let target = usize::try_from(target)
                    .map_err(|_| Error::internal("jump target did not fit usize"))?;
                terminal_tail = conditional_index + 1;
                if truthy == branch_on_true {
                    follow_jump_target(target, &mut label_references)?;
                    folded_goto = true;
                } else {
                    label_references[target] = label_references[target]
                        .checked_sub(1)
                        .ok_or_else(|| Error::internal("jump label reference count underflow"))?;
                    index = terminal_tail;
                    continue;
                }
            }
        }

        let mut followed_target = None;
        if !folded_goto && let Some(target) = branch_target(&code[index])? {
            followed_target = Some(follow_jump_target(target, &mut label_references)?);
        }

        // QuickJS also folds `if_x(l1); goto(l2); label(l1)` to the opposite
        // conditional targeting `l2`. The Goto is consumed, its existing l2
        // reference is reused by the conditional, and l1 loses the reference
        // transferred above. This must happen before either branch's late
        // readonly throw updates the shared label table.
        if !folded_goto
            && matches!(
                code[index],
                Instruction::IfFalse(_) | Instruction::IfTrue(_)
            )
            && let Some(effective_target) = followed_target
        {
            let mut goto_index = index + 1;
            while goto_index < code.len() && !survives_first_pass[goto_index] {
                goto_index += 1;
            }
            if goto_index < code.len()
                && !has_physical_label[goto_index]
                && matches!(code[goto_index], Instruction::Goto(_))
            {
                let mut after_goto = goto_index + 1;
                while after_goto < code.len() && !survives_first_pass[after_goto] {
                    after_goto += 1;
                }
                let has_effective_label = after_goto < code.len()
                    && ((has_physical_label[after_goto] && after_goto == effective_target)
                        || (matches!(code[after_goto], Instruction::Goto(_))
                            && branch_target(&code[after_goto])? == Some(effective_target)));
                if has_effective_label {
                    if pc_sites[goto_index].is_some() {
                        current_site = pc_sites[goto_index];
                    }
                    label_references[effective_target] = label_references[effective_target]
                        .checked_sub(1)
                        .ok_or_else(|| Error::internal("jump label reference count underflow"))?;
                    index = after_goto;
                    continue;
                }
            }
        }

        let terminal = folded_goto
            || matches!(
                code[index],
                Instruction::Goto(_)
                    | Instruction::Return
                    | Instruction::Throw
                    | Instruction::Ret
                    | Instruction::ThrowReadOnly(_)
                    | Instruction::ThrowRedeclaration(_)
            );
        if !terminal {
            index += 1;
            continue;
        }

        let terminal_index = index;
        let mut dead_index = terminal_tail;
        while dead_index < code.len() {
            if !survives_first_pass[dead_index] {
                dead_index += 1;
                continue;
            }
            // The first pass emits its final removed marker before the label,
            // so the second pass observes it even when another live reference
            // makes that label the stopping point.
            if marker_before_label[dead_index].is_some() {
                current_site = marker_before_label[dead_index];
            }
            if label_references[dead_index] > 0 {
                break;
            }
            if pc_sites[dead_index].is_some() {
                current_site = pc_sites[dead_index];
            }
            if let Some(target) = label_target(&code[dead_index])? {
                label_references[target] = label_references[target]
                    .checked_sub(1)
                    .ok_or_else(|| Error::internal("jump label reference count underflow"))?;
            }
            dead_index += 1;
        }
        if matches!(
            code[terminal_index],
            Instruction::ThrowReadOnly(_) | Instruction::ThrowRedeclaration(_)
        ) {
            late_throw_sites.push((terminal_index, current_site));
        }
        index = dead_index;
    }

    for (index, site) in late_throw_sites {
        pc_sites[index] = site;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{apply_quickjs_late_throw_sites, fold_quickjs_constant_branches};
    use crate::engine::code::bytecode::Instruction;

    #[test]
    fn lazy_branch_entries_preserve_targets_of_earlier_removed_branches() {
        use Instruction::*;
        // The first rewrite removes the only branch to PC 4. The second
        // candidate must still see the original entry map and remain intact.
        let mut code = [Nop, PushFalse, IfTrue(4), PushTrue, IfTrue(6), Nop, Return];
        fold_quickjs_constant_branches(&mut code);
        assert!(matches!(code[1], Nop));
        assert!(matches!(code[2], Nop));
        assert!(matches!(code[3], PushTrue));
        assert!(matches!(code[4], IfTrue(6)));
    }

    #[test]
    fn late_throw_projection_keeps_straight_line_sites_and_validation_order() {
        use crate::source::SourceOffset;
        use Instruction::*;
        let start = Some(SourceOffset::try_from_usize(3).unwrap());
        let dead = Some(SourceOffset::try_from_usize(29).unwrap());
        let code = [PushI32(1), Return, Nop];
        let original = [start, None, dead];
        let mut sites = original;
        apply_quickjs_late_throw_sites(&code, &mut sites).unwrap();
        assert_eq!(sites, original);
        assert_eq!(
            apply_quickjs_late_throw_sites(&code, &mut [])
                .unwrap_err()
                .message(),
            "lowered instructions and source markers have different lengths"
        );
        // No late throw is present, but unreachable invalid targets must still
        // fail in the projection before later publication validators run.
        for target in [Goto(9), IfTrue(9), IfFalse(9), Catch(9), Gosub(9)] {
            let code = [Return, target];
            assert_eq!(
                apply_quickjs_late_throw_sites(&code, &mut [start, dead])
                    .unwrap_err()
                    .message(),
                "jump target is out of bounds"
            );
        }
        // A late throw with no labels still requires the ordered dead-source
        // projection: it inherits the final source marker after its terminal.
        let mut sites = [start, dead];
        apply_quickjs_late_throw_sites(&[ThrowReadOnly(0), Nop], &mut sites).unwrap();
        assert_eq!(sites, [dead, dead]);
    }
}
