//! Where a function's lexical bindings are known to be initialized, and
//! where their cells are still needed.
//!
//! A forward pass over the stack code computes, for every instruction, the
//! bindings that every path to it has initialized. Reads and writes there
//! need no TDZ check; a closure created there captures only initialized
//! bindings, so its code needs none either; and a captured binding that is
//! initialized wherever it is used can get its cell from its initializer.
//!
//! A backward pass finds the `CloseLocal`s after which the frame does not
//! use the binding again before its scope is entered anew: those need no
//! copy of the cell.
//!
//! Both passes keep one bit per binding and join point, and repeat until no
//! back edge changes a join. A function with too many of both gets no facts.

use super::analysis::Analysis;
use super::{ClosureSource, ClosureVariableKind, EvalBindingSource, Instruction, UnlinkedFunction};

/// The most words of join-point state a function may take.
const MAX_WORDS: usize = 1 << 16;
/// The most repetitions of a pass; nested loops take one or two.
const MAX_PASSES: usize = 12;

/// Not a tracked binding, or not a join point.
const NONE: u32 = u32::MAX;

/// What is known of one tracked local.
#[derive(Clone, Copy, Default)]
struct Local {
    /// Some use may find it uninitialized, or is not one the passes model.
    observed: bool,
    /// The number of `InitializeLocal`s.
    initializers: u32,
    /// Its scope's entry resets it.
    reset: bool,
    /// Something names it ahead of that.
    early: bool,
    /// A child captures it: it lives in a cell.
    captured: bool,
}

#[derive(Default)]
pub(super) struct BindingFlow {
    /// The tracked index of each local; empty when nothing is tracked.
    locals: Vec<u32>,
    facts: Vec<Local>,
    /// By instruction: a checked access that finds an initialized binding.
    proven: Vec<bool>,
    /// The closes that need no copy, ascending.
    dead_closes: Vec<usize>,
    /// For each constant that is a child with lexical captures, whether each
    /// capture is initialized wherever the child is created.
    children: Vec<Option<Box<[bool]>>>,
}

fn has(bits: &[u64], index: u32) -> bool {
    bits[index as usize / 64] >> (index % 64) & 1 != 0
}

fn put(bits: &mut [u64], index: u32, value: bool) {
    let bit = 1 << (index % 64);
    if value {
        bits[index as usize / 64] |= bit;
    } else {
        bits[index as usize / 64] &= !bit;
    }
}

/// The state at each join point.
struct Joins<'a> {
    /// The row of each instruction that is one, else [`NONE`].
    row: Vec<u32>,
    bits: Vec<u64>,
    words: usize,
    analysis: &'a Analysis,
}

impl<'a> Joins<'a> {
    fn new(analysis: &'a Analysis, words: usize) -> Option<Joins<'a>> {
        let mut rows = 0;
        let row = analysis
            .label
            .iter()
            .map(|&label| {
                if label {
                    rows += 1;
                    rows - 1
                } else {
                    NONE
                }
            })
            .collect();
        let bits = (rows as usize).checked_mul(words)?;
        (bits <= MAX_WORDS).then(|| Joins {
            row,
            bits: vec![0; bits],
            words,
            analysis,
        })
    }

    fn at(&self, pc: usize) -> &[u64] {
        let start = self.row[pc] as usize * self.words;
        &self.bits[start..start + self.words]
    }

    fn at_mut(&mut self, pc: usize) -> &mut [u64] {
        let start = self.row[pc] as usize * self.words;
        &mut self.bits[start..start + self.words]
    }

    /// Keeps at join `pc` only what `state` has; whether that lost anything.
    fn meet(&mut self, pc: usize, state: &[u64]) -> bool {
        let mut changed = false;
        for (word, &other) in self.at_mut(pc).iter_mut().zip(state) {
            changed |= *word & !other != 0;
            *word &= other;
        }
        changed
    }
}

impl BindingFlow {
    /// `captures` says which of the function's own captures are initialized
    /// whenever it runs.
    pub(super) fn plan(
        function: &UnlinkedFunction,
        analysis: &Analysis,
        captures: &[bool],
    ) -> BindingFlow {
        let definitions = function.local_definitions();
        let variables = function.closure_variables();
        let checked = |instruction: &Instruction| {
            matches!(
                instruction,
                Instruction::GetVarRefCheck(_) | Instruction::PutVarRefCheck(_)
            )
        };
        let lexical = definitions.iter().any(|local| local.is_lexical);
        if !lexical && !function.code().iter().any(checked) && !Self::has_children(function) {
            return BindingFlow::default();
        }
        let track = |tracked: &mut u32, tracks: bool| {
            if tracks {
                *tracked += 1;
                *tracked - 1
            } else {
                NONE
            }
        };
        let mut tracked = 0;
        let locals = definitions
            .iter()
            .map(|local| track(&mut tracked, local.is_lexical))
            .collect();
        let facts = vec![Local::default(); tracked as usize];
        let closures: Vec<u32> = variables
            .iter()
            .map(|variable| track(&mut tracked, variable.is_lexical))
            .collect();
        let words = (tracked as usize).div_ceil(64);
        let Some(joins) = Joins::new(analysis, words) else {
            return BindingFlow::default();
        };
        let mut flow = BindingFlow {
            facts,
            proven: vec![false; function.code().len()],
            locals,
            dead_closes: Vec::new(),
            children: Vec::new(),
        };
        flow.model(function);
        if !flow.forward(function, joins, &closures, captures, words) {
            return BindingFlow::default();
        }
        if flow.closes(function)
            && let Some(joins) = Joins::new(analysis, words)
        {
            flow.backward(function, joins, words);
        }
        flow
    }

    fn has_children(function: &UnlinkedFunction) -> bool {
        function
            .constants()
            .iter()
            .any(|constant| constant.as_child().is_some())
    }

    /// Records the uses outside the two passes' model, the resets and the
    /// initializers.
    fn model(&mut self, function: &UnlinkedFunction) {
        for (local, definition) in function.local_definitions().iter().enumerate() {
            if self.locals[local] != NONE
                && (definition.kind != ClosureVariableKind::Normal
                    || definition.is_parameter_initializer
                    || local < usize::from(function.metadata().parameter_environment_local_count))
            {
                self.facts[self.locals[local] as usize].observed = true;
            }
        }
        for child in function.constants().iter().filter_map(|c| c.as_child()) {
            for variable in child.closure_variables() {
                if let ClosureSource::ParentLocal(local) = variable.source
                    && let Some(fact) = self.fact(local)
                {
                    fact.captured = true;
                }
            }
        }
        // A direct `eval` can name them at any time.
        for binding in function
            .eval_environments()
            .iter()
            .flat_map(|environment| environment.scopes.iter())
            .flat_map(|scope| scope.bindings.iter())
        {
            if let EvalBindingSource::Local(local) = binding.source
                && self.locals[local as usize] != NONE
            {
                self.facts[self.locals[local as usize] as usize].observed = true;
            }
        }
        for instruction in function.code() {
            match *instruction {
                Instruction::FClosure(constant) => {
                    let child = function
                        .constants()
                        .get(constant as usize)
                        .and_then(|constant| constant.as_child());
                    for variable in child.into_iter().flat_map(|c| c.closure_variables()) {
                        if let ClosureSource::ParentLocal(local) = variable.source
                            && let Some(fact) = self.fact(local)
                        {
                            fact.early |= !fact.reset;
                        }
                    }
                }
                Instruction::GetLocal(local)
                | Instruction::GetLocalCheck(local)
                | Instruction::PutLocal(local)
                | Instruction::PutLocalCheck(local)
                | Instruction::SetLocal(local)
                | Instruction::SetLocalCheck(local)
                | Instruction::CloseLocal(local) => {
                    if let Some(fact) = self.fact(local) {
                        fact.early |= !fact.reset;
                    }
                }
                Instruction::SetLocalUninitialized(local) => {
                    if let Some(fact) = self.fact(local) {
                        fact.reset = true;
                    }
                }
                Instruction::InitializeLocal(local) => {
                    if let Some(fact) = self.fact(local) {
                        fact.initializers += 1;
                    }
                }
                _ => {}
            }
        }
    }

    fn fact(&mut self, local: u16) -> Option<&mut Local> {
        let index = self.locals[local as usize];
        (index != NONE).then(|| &mut self.facts[index as usize])
    }

    /// `false` when it gave up.
    fn forward(
        &mut self,
        function: &UnlinkedFunction,
        mut joins: Joins<'_>,
        closures: &[u32],
        captures: &[bool],
        words: usize,
    ) -> bool {
        joins.bits.fill(u64::MAX);
        let analysis = joins.analysis;
        let mut entry = vec![0_u64; words];
        for (index, &closure) in closures.iter().enumerate() {
            if closure != NONE && captures.get(index) == Some(&true) {
                put(&mut entry, closure, true);
            }
        }
        // Where each local is last reset, for a `finally` subroutine.
        let mut last_reset = vec![0_usize; self.facts.len()];
        for (pc, instruction) in function.code().iter().enumerate() {
            if let Instruction::SetLocalUninitialized(local) = *instruction
                && self.locals[local as usize] != NONE
            {
                last_reset[self.locals[local as usize] as usize] = pc;
            }
        }
        for _ in 0..MAX_PASSES {
            self.children.clear();
            self.children.resize(function.constants().len(), None);
            let mut unobserved = self.facts.clone();
            let mut state = entry.clone();
            // Whether the previous instruction runs into this one.
            let mut falls = true;
            let mut again = false;
            for (pc, instruction) in function.code().iter().enumerate() {
                if analysis.depth[pc].is_none() {
                    falls = false;
                    continue;
                }
                if analysis.label[pc] {
                    if falls {
                        joins.meet(pc, &state);
                    }
                    state.copy_from_slice(joins.at(pc));
                }
                falls = true;
                let mut touch = |local: u16, state: &[u64]| {
                    let index = self.locals[local as usize];
                    if index != NONE && !has(state, index) {
                        unobserved[index as usize].observed = true;
                    }
                };
                use Instruction as I;
                match *instruction {
                    I::GetLocal(local) | I::CloseLocal(local) => touch(local, &state),
                    I::GetLocalCheck(local) | I::PutLocalCheck(local) | I::SetLocalCheck(local) => {
                        touch(local, &state);
                        let index = self.locals[local as usize];
                        if index != NONE {
                            self.proven[pc] = has(&state, index);
                            put(&mut state, index, true);
                        }
                    }
                    I::PutLocal(local)
                    | I::SetLocal(local)
                    | I::InitializeDerivedLocal(local)
                    | I::ReturnDerived(local) => {
                        touch(local, &state);
                        let index = self.locals[local as usize];
                        if index != NONE {
                            put(&mut state, index, true);
                        }
                    }
                    I::InitializeLocal(local) => {
                        let index = self.locals[local as usize];
                        if index != NONE {
                            put(&mut state, index, true);
                        }
                    }
                    I::SetLocalUninitialized(local) => {
                        let index = self.locals[local as usize];
                        if index != NONE {
                            put(&mut state, index, false);
                            // A handler may take over from here on.
                            for (_, region) in analysis.chain(pc) {
                                if !region.iterator {
                                    let handler = joins.at_mut(region.target);
                                    again |= region.target <= pc && has(handler, index);
                                    put(handler, index, false);
                                }
                            }
                        }
                    }
                    I::GetVarRefCheck(closure) | I::PutVarRefCheck(closure) => {
                        let index = closures[closure as usize];
                        if index != NONE {
                            self.proven[pc] = has(&state, index);
                            put(&mut state, index, true);
                        }
                    }
                    I::InitializeVarRef(closure) => {
                        let index = closures[closure as usize];
                        if index != NONE {
                            put(&mut state, index, true);
                        }
                    }
                    I::FClosure(constant) => {
                        let Some(child) = function
                            .constants()
                            .get(constant as usize)
                            .and_then(|constant| constant.as_child())
                        else {
                            return false;
                        };
                        let known = |source: ClosureSource| match source {
                            ClosureSource::ParentLocal(local) => {
                                let index = self.locals[local as usize];
                                index != NONE && has(&state, index)
                            }
                            ClosureSource::ParentClosure(closure) => {
                                let index = closures[closure as usize];
                                index != NONE && has(&state, index)
                            }
                            _ => false,
                        };
                        let variables = child.closure_variables();
                        for variable in variables {
                            if let ClosureSource::ParentLocal(local) = variable.source {
                                touch(local, &state);
                            }
                        }
                        let slot = &mut self.children[constant as usize];
                        match slot {
                            Some(slot) => {
                                for (slot, variable) in slot.iter_mut().zip(variables) {
                                    *slot &= known(variable.source);
                                }
                            }
                            None => {
                                *slot = Some(variables.iter().map(|v| known(v.source)).collect());
                            }
                        }
                    }
                    I::Gosub(target) => {
                        let target = target as usize;
                        again |= joins.meet(target, &state) && target <= pc;
                        // It comes back with nothing lost but the lifetimes
                        // that began there.
                        for (index, &reset) in last_reset.iter().enumerate() {
                            if reset >= target {
                                put(&mut state, index as u32, false);
                            }
                        }
                    }
                    _ => {}
                }
                match *instruction {
                    I::Return
                    | I::ReturnDerived(_)
                    | I::Throw
                    | I::Ret
                    | I::ThrowReadOnly(_)
                    | I::ThrowRedeclaration(_)
                    | I::ThrowDeleteSuper
                    | I::ThrowIteratorMissingThrow => falls = false,
                    I::Goto(target) => {
                        again |= joins.meet(target as usize, &state) && target as usize <= pc;
                        falls = false;
                    }
                    I::IfFalse(target) | I::IfTrue(target) | I::Catch(target) => {
                        again |= joins.meet(target as usize, &state) && target as usize <= pc;
                    }
                    _ => {}
                }
            }
            if !again {
                self.facts = unobserved;
                return true;
            }
        }
        false
    }

    /// Whether the function closes a cell the frame could keep.
    fn closes(&self, function: &UnlinkedFunction) -> bool {
        function.eval_environments().is_empty()
            && function.code().iter().any(|instruction| {
                matches!(*instruction, Instruction::CloseLocal(local)
                    if self.of(local).is_some_and(|fact| fact.captured))
            })
    }

    /// Liveness of the frame's use of each local's cell; the joins hold the
    /// complement, so that both passes start from ones and only lose them.
    fn backward(&mut self, function: &UnlinkedFunction, mut joins: Joins<'_>, words: usize) {
        joins.bits.fill(u64::MAX);
        let analysis = joins.analysis;
        // The joins read by a jump back, before the pass has reached them.
        let mut read_early = vec![false; analysis.label.len()];
        for _ in 0..MAX_PASSES {
            self.dead_closes.clear();
            let mut again = false;
            let mut unused = vec![u64::MAX; words];
            for (pc, instruction) in function.code().iter().enumerate().rev() {
                if analysis.depth[pc].is_none() {
                    continue;
                }
                use Instruction as I;
                match *instruction {
                    I::Return
                    | I::ReturnDerived(_)
                    | I::Throw
                    | I::Ret
                    | I::ThrowReadOnly(_)
                    | I::ThrowRedeclaration(_)
                    | I::ThrowDeleteSuper
                    | I::ThrowIteratorMissingThrow => unused.fill(u64::MAX),
                    I::Goto(target) => {
                        read_early[target as usize] |= target as usize <= pc;
                        unused.copy_from_slice(joins.at(target as usize));
                    }
                    I::IfFalse(target) | I::IfTrue(target) => {
                        read_early[target as usize] |= target as usize <= pc;
                        for (word, &other) in unused.iter_mut().zip(joins.at(target as usize)) {
                            *word &= other;
                        }
                    }
                    // Where `Ret` comes back to is not modeled.
                    I::Gosub(_) => {
                        self.dead_closes.clear();
                        return;
                    }
                    _ => {}
                }
                let locals = &self.locals;
                let mut set = |local: u16, value: bool| {
                    let index = locals[local as usize];
                    index != NONE && {
                        let before = has(&unused, index);
                        put(&mut unused, index, value);
                        before
                    }
                };
                match *instruction {
                    I::SetLocalUninitialized(local) => {
                        set(local, true);
                    }
                    I::GetLocal(local)
                    | I::GetLocalCheck(local)
                    | I::PutLocal(local)
                    | I::PutLocalCheck(local)
                    | I::SetLocal(local)
                    | I::SetLocalCheck(local)
                    | I::InitializeLocal(local)
                    | I::InitializeDerivedLocal(local)
                    | I::ReturnDerived(local) => {
                        set(local, false);
                    }
                    I::CloseLocal(local) => {
                        // Private names and hidden environments have
                        // accesses of their own.
                        if set(local, false)
                            && function.local_definitions()[local as usize].kind
                                == ClosureVariableKind::Normal
                        {
                            self.dead_closes.push(pc);
                        }
                    }
                    I::FClosure(constant) => {
                        let child = function.constants()[constant as usize]
                            .as_child()
                            .expect("a child");
                        for capture in child.closure_variables() {
                            if let ClosureSource::ParentLocal(local) = capture.source {
                                set(local, false);
                            }
                        }
                    }
                    _ => {}
                }
                // Any instruction in a region may continue at its handler.
                for (_, region) in analysis.chain(pc) {
                    if !region.iterator {
                        read_early[region.target] |= region.target <= pc;
                        for (word, &other) in unused.iter_mut().zip(joins.at(region.target)) {
                            *word &= other;
                        }
                    }
                }
                if analysis.label[pc] {
                    again |= joins.meet(pc, &unused) && read_early[pc];
                }
            }
            if !again {
                self.dead_closes.reverse();
                return;
            }
        }
        self.dead_closes.clear();
    }

    /// Whether the checked access at `pc` needs no check.
    pub(super) fn is_proven(&self, pc: usize) -> bool {
        self.proven.get(pc) == Some(&true)
    }

    fn of(&self, local: u16) -> Option<Local> {
        let index = *self.locals.get(local as usize)?;
        (index != NONE).then(|| self.facts[index as usize])
    }

    /// Whether nothing can see `local` between its scope's entry and its one
    /// initializer, so that the entry's reset does nothing.
    pub(super) fn starts_at_initializer(&self, local: u16) -> bool {
        self.of(local)
            .is_some_and(|fact| !fact.observed && fact.initializers == 1)
    }

    /// Whether entering `local`'s scope resets it, so that the function's
    /// entry need not.
    pub(super) fn is_reset(&self, local: u16) -> bool {
        self.of(local).is_some_and(|fact| fact.reset && !fact.early)
    }

    pub(super) fn is_dead_close(&self, pc: usize) -> bool {
        self.dead_closes.binary_search(&pc).is_ok()
    }

    /// Takes the captures of child `constant` known to be initialized.
    pub(super) fn child_captures(&self, constant: usize) -> Option<&[bool]> {
        self.children.get(constant)?.as_deref()
    }
}
