//! What a search with very many ways has tried, so that it takes none twice.
//!
//! A backtracking search for `^(a+)+$` in `aaaa…b` doubles its work with every
//! `a`. It comes to the same instruction at the same place in the input again
//! and again, and fails there every time. [`Tried`] notes those states. A state
//! is an instruction, a position, and the registers and captures that decide
//! how the search goes on from there ([`Cells`]). The first visit ends in a
//! match, which ends the search, or in vain, and then so does every later one.
//!
//! A lookaround is the exception: once its body matched, what was tried in it
//! was not in vain. Its notes are forgotten then, by counting its rounds.
//!
//! Notes cost more than an ordinary match, so the executor takes them only
//! once an attempt has gone on for long.
//!
//! The table of notes is that of the Sanderling browser
//! (`js/vendor/regress/src/tried.rs`, BSD-3-Clause, see `NOTICE`), adapted to
//! the instructions and registers of this engine.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::mem::{replace, size_of};

use super::{CompiledRegExp, Instruction};

/// The registers and captures that some instruction reads, at most 64.
///
/// For each instruction, a bit tells which of them may be read from there on
/// before they are written. Only those are part of a state: the counter of a
/// loop that is over would make equal states look different.
struct Cells {
    registers: usize,
    /// The capture slots that a back-reference reads, in order.
    slots: Vec<usize>,
    /// By instruction. `None` when there are too many cells: all count then.
    live: Option<Vec<u64>>,
}

impl Cells {
    fn new(program: &CompiledRegExp) -> Option<Self> {
        let instructions = program.instructions();
        let mut slots = Vec::new();
        for instruction in instructions {
            if let Instruction::BackReference { captures, .. }
            | Instruction::BackwardBackReference { captures, .. } = instruction
            {
                slots.try_reserve(captures.len() * 2).ok()?;
                slots.extend(
                    (captures.iter())
                        .flat_map(|&capture| [0, 1].map(|end| capture as usize * 2 + end)),
                );
            }
        }
        slots.sort_unstable();
        slots.dedup();
        let mut cells = Self {
            registers: usize::from(program.register_count()),
            slots,
            live: None,
        };
        if cells.registers + cells.slots.len() <= 64 {
            cells.live = Some(cells.flow(instructions)?);
        }
        Some(cells)
    }

    fn slot(&self, slot: usize) -> u64 {
        (self.slots.binary_search(&slot)).map_or(0, |index| 1 << (self.registers + index))
    }

    /// What `instruction` reads, and what it writes in any case.
    fn uses(&self, instruction: &Instruction) -> (u64, u64) {
        match instruction {
            Instruction::Loop { register, .. } | Instruction::CheckAdvance { register } => {
                (1 << register, 0)
            }
            Instruction::SetRegister { register, .. } | Instruction::SavePosition { register } => {
                (0, 1 << register)
            }
            Instruction::BackReference { captures, .. }
            | Instruction::BackwardBackReference { captures, .. } => {
                let reads = captures.iter().fold(0, |reads, &capture| {
                    reads | self.slot(capture as usize * 2) | self.slot(capture as usize * 2 + 1)
                });
                (reads, 0)
            }
            Instruction::SaveStart { capture } => (0, self.slot(*capture as usize * 2)),
            Instruction::SaveEnd { capture } => (0, self.slot(*capture as usize * 2 + 1)),
            Instruction::ResetCaptures { from, to } => {
                let range = usize::from(*from) * 2..=usize::from(*to) * 2 + 1;
                let writes = (self.slots.iter().enumerate())
                    .filter(|(_, slot)| range.contains(slot))
                    .fold(0, |writes, (index, _)| {
                        writes | (1 << (self.registers + index))
                    });
                (0, writes)
            }
            _ => (0, 0),
        }
    }

    fn flow(&self, instructions: &[Instruction]) -> Option<Vec<u64>> {
        let mut live = Vec::new();
        live.try_reserve_exact(instructions.len()).ok()?;
        live.resize(instructions.len(), 0u64);
        loop {
            let mut changed = false;
            for (pc, instruction) in instructions.iter().enumerate().rev() {
                let at = |pc: usize| live.get(pc).copied().unwrap_or(0);
                let after = match instruction {
                    Instruction::Match => 0,
                    Instruction::Jump { target } => at(*target),
                    Instruction::Split { first, second } => at(*first) | at(*second),
                    Instruction::Loop { target, .. } | Instruction::LookAhead { target, .. } => {
                        at(pc + 1) | at(*target)
                    }
                    _ => at(pc + 1),
                };
                let (reads, writes) = self.uses(instruction);
                let before = reads | (after & !writes);
                changed |= live[pc] != before;
                live[pc] = before;
            }
            if !changed {
                return Some(live);
            }
        }
    }
}

/// 32 positions of the input in a row, for one instruction and one [`Tried::ids`].
#[derive(Clone, Copy, Default)]
struct Note {
    pc: u32,
    chunk: u32,
    cells: u32,
    round: u32,
    /// A bit for each position. The note is free if this is 0.
    positions: u32,
}

/// The value of a register for a state, besides a counter's own.
#[derive(Clone, Copy)]
pub(super) enum Cell {
    Unset,
    Counter(u32),
    Position(usize),
}

pub(super) struct Tried {
    cells: Cells,
    /// Whether the position only moves forward, but for the end of a
    /// lookahead. Then all that a saved position can tell is whether the
    /// search has moved since.
    forward: bool,
    /// By instruction: the innermost lookaround it is in, or 0.
    looks: Vec<u32>,
    /// By lookaround: how often its body matched.
    rounds: Vec<u32>,
    /// The values that the live cells had, each with a number from 1 on.
    ids: BTreeMap<Box<[u64]>, u32>,
    /// The values of the state at hand.
    values: Vec<u64>,
    notes: Vec<Note>,
    most: usize,
}

impl Tried {
    const FEWEST: usize = 1 << 8;
    /// 20 MiB. With more to note, older notes give way.
    const MOST: usize = 1 << 20;
    const MOST_IDS: usize = 1 << 16;
    /// How many places in a row can hold a note.
    const NEAR: usize = 8;

    /// `limit`: the most bytes the notes may take, or 0. `None` without the memory for it.
    pub(super) fn new(program: &CompiledRegExp, limit: usize) -> Option<Box<Self>> {
        let instructions = program.instructions();
        let mut looks = Vec::new();
        looks.try_reserve_exact(instructions.len()).ok()?;
        let mut open = Vec::new();
        let mut count = 0;
        for instruction in instructions {
            looks.push(open.last().copied().unwrap_or(0));
            match instruction {
                Instruction::LookAhead { .. } => {
                    count += 1;
                    open.push(count);
                }
                Instruction::LookAheadEnd { .. } => {
                    open.pop();
                }
                _ => {}
            }
        }
        let mut most = Self::MOST;
        while limit != 0 && most > Self::FEWEST && most * size_of::<Note>() > limit {
            most /= 4;
        }
        Some(Box::new(Self {
            cells: Cells::new(program)?,
            forward: !instructions.iter().any(|instruction| {
                matches!(
                    instruction,
                    Instruction::Prev | Instruction::BackwardBackReference { .. }
                )
            }),
            looks,
            rounds: alloc::vec![0; count as usize + 1],
            ids: BTreeMap::new(),
            values: Vec::new(),
            notes: Self::table(Self::FEWEST)?,
            most,
        }))
    }

    fn table(len: usize) -> Option<Vec<Note>> {
        let mut notes = Vec::new();
        notes.try_reserve_exact(len).ok()?;
        notes.resize(len, Note::default());
        Some(notes)
    }

    /// The lookaround that ends at `pc` matched: not all that was tried in it was in vain.
    pub(super) fn matched(&mut self, pc: usize) {
        let round = &mut self.rounds[self.looks[pc] as usize];
        *round = round.wrapping_add(1);
        if *round == 0 {
            self.notes.fill(Note::default());
        }
    }

    /// Whether the search was at `pc` and `position` in this state before. Notes that it is now.
    pub(super) fn again(
        &mut self,
        pc: usize,
        position: usize,
        register: impl Fn(usize) -> Cell,
        captures: &[Option<usize>],
    ) -> bool {
        let note = Note {
            pc: pc as u32,
            chunk: (position >> 5) as u32,
            cells: self.id(pc, position, register, captures),
            round: self.rounds[self.looks[pc] as usize],
            positions: 1 << (position & 31),
        };
        loop {
            let hash = Self::hash(&note);
            let mask = self.notes.len() - 1;
            for i in 0..Self::NEAR {
                let found = &mut self.notes[(hash + i) & mask];
                if found.positions == 0 {
                    *found = note;
                    return false;
                }
                if (found.pc, found.chunk, found.cells) == (note.pc, note.chunk, note.cells) {
                    if found.round != note.round {
                        *found = note;
                        return false;
                    }
                    let known = found.positions & note.positions != 0;
                    found.positions |= note.positions;
                    return known;
                }
            }
            if !self.grow() {
                self.notes[(hash + (hash >> 24) % Self::NEAR) & mask] = note;
                return false;
            }
        }
    }

    /// The number of what the live cells hold, or 0 if there are none.
    fn id(
        &mut self,
        pc: usize,
        position: usize,
        register: impl Fn(usize) -> Cell,
        captures: &[Option<usize>],
    ) -> u32 {
        let live = self.cells.live.as_ref().map(|live| live[pc]);
        if live == Some(0) {
            return 0;
        }
        self.values.clear();
        let count = self.cells.registers + self.cells.slots.len();
        for index in 0..count {
            if live.is_some_and(|live| live & (1 << index) == 0) {
                continue;
            }
            // Which cells are live goes by the instruction, and what a cell
            // is for never changes there: the values alone are enough.
            let value = if index < self.cells.registers {
                match register(index) {
                    Cell::Unset => 0,
                    Cell::Counter(count) => 1 + u64::from(count),
                    Cell::Position(at) if self.forward => 1 + u64::from(at == position),
                    Cell::Position(at) => 1 + at as u64,
                }
            } else {
                captures[self.cells.slots[index - self.cells.registers]]
                    .map_or(0, |at| 1 + at as u64)
            };
            self.values.push(value);
        }
        if let Some(&id) = self.ids.get(self.values.as_slice()) {
            return id;
        }
        if self.ids.len() >= Self::MOST_IDS {
            self.ids.clear();
            self.notes.fill(Note::default());
        }
        let id = self.ids.len() as u32 + 1;
        self.ids.insert(self.values.as_slice().into(), id);
        id
    }

    fn hash(note: &Note) -> usize {
        let place = (u64::from(note.pc) << 32) | u64::from(note.chunk);
        let key = place ^ u64::from(note.cells).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let hash = (key ^ (key >> 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        // Below 2^32, for targets where that is all of a usize.
        (hash >> 32) as usize
    }

    /// Makes room for four times as many. Notes that find no place are forgotten.
    #[cold]
    fn grow(&mut self) -> bool {
        if self.notes.len() >= self.most {
            return false;
        }
        let Some(more) = Self::table(self.notes.len() * 4) else {
            self.most = self.notes.len();
            return false;
        };
        let mask = more.len() - 1;
        for note in replace(&mut self.notes, more) {
            if note.positions == 0 {
                continue;
            }
            let hash = Self::hash(&note);
            let free = (0..Self::NEAR)
                .map(|i| (hash + i) & mask)
                .find(|&i| self.notes[i].positions == 0);
            if let Some(free) = free {
                self.notes[free] = note;
            }
        }
        true
    }
}
