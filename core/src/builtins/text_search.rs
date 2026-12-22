//! Searching strings where they are stored, without copying them out.
//!
//! A start is a candidate when the first and the last unit of the needle are
//! where they would be; only candidates are compared in full. The scan takes
//! 32 starts at a time, written so that the compiler turns it into vector
//! instructions.

use alloc::vec::Vec;

use crate::heap::string::UnitSlice;
use crate::value::StringId;
use crate::vm::{Cx, Throw, error};

/// Starts scanned between two polls.
const CHUNK: usize = 16 << 10;
const LANES: usize = 32;

/// The needle in the width of the text it is looked for in.
enum Needle {
    /// The needle has the text's width: it is read where it is.
    Stored,
    /// A copy of a needle of one byte a unit, for a wide text.
    Wide(Vec<u16>),
}

/// The first start in `heads` whose unit is `first` while the one at the same place in `tails` is
/// `last`.
#[inline]
fn candidate<T: Copy + Eq>(heads: &[T], tails: &[T], first: T, last: T) -> Option<usize> {
    let hit = |(&head, &tail): (&T, &T)| (head == first) & (tail == last);
    let (blocks, rest) = heads.as_chunks::<LANES>();
    let (tail_blocks, tail_rest) = tails.as_chunks::<LANES>();
    for (index, (head, tail)) in blocks.iter().zip(tail_blocks).enumerate() {
        let any = head
            .iter()
            .zip(tail)
            .fold(0_u8, |any, pair| any | u8::from(hit(pair)));
        if any != 0 {
            let at = head.iter().zip(tail).position(hit)?;
            return Some(index * LANES + at);
        }
    }
    let at = rest.iter().zip(tail_rest).position(hit)?;
    Some(blocks.len() * LANES + at)
}

/// The last start in `heads` as [`candidate`] defines it.
fn last_candidate<T: Copy + Eq>(heads: &[T], tails: &[T], first: T, last: T) -> Option<usize> {
    let hit = |(&head, &tail): (&T, &T)| (head == first) & (tail == last);
    let (rest, blocks) = heads.as_rchunks::<LANES>();
    let (tail_rest, tail_blocks) = tails.as_rchunks::<LANES>();
    for (index, (head, tail)) in blocks.iter().zip(tail_blocks).enumerate().rev() {
        let any = head
            .iter()
            .zip(tail)
            .fold(0_u8, |any, pair| any | u8::from(hit(pair)));
        if any != 0 {
            let at = head.iter().zip(tail).rposition(hit)?;
            return Some(rest.len() + index * LANES + at);
        }
    }
    rest.iter().zip(tail_rest).rposition(hit)
}

/// What one stretch of the scan found.
enum Step {
    Found(usize),
    /// A candidate that was not the needle.
    Miss(usize),
    Nothing,
}

/// Looks for `needle` at the starts `from..to` of `text`, the first (or the last) one first, and
/// stops at the first candidate.
fn step<T: Copy + Eq>(text: &[T], needle: &[T], from: usize, to: usize, backwards: bool) -> Step {
    let gap = needle.len() - 1;
    let (heads, tails) = (&text[from..to], &text[from + gap..to + gap]);
    let find = if backwards { last_candidate } else { candidate };
    let Some(at) = find(heads, tails, needle[0], needle[gap]) else {
        return Step::Nothing;
    };
    let at = from + at;
    if text[at..at + needle.len()] == *needle {
        Step::Found(at)
    } else {
        Step::Miss(at)
    }
}

/// `needle` in the width of `text`; `None` when it cannot occur: a wide string has a unit that a
/// narrow one cannot hold.
fn prepare(cx: &mut Cx<'_>, text: StringId, needle: StringId) -> Result<Option<Needle>, Throw> {
    match (view(cx, text), view(cx, needle)) {
        (UnitSlice::OneByte(_), UnitSlice::OneByte(_))
        | (UnitSlice::TwoByte(_), UnitSlice::TwoByte(_)) => Ok(Some(Needle::Stored)),
        (UnitSlice::OneByte(_), UnitSlice::TwoByte(_)) => Ok(None),
        (UnitSlice::TwoByte(_), UnitSlice::OneByte(_)) => {
            crate::vm::ops::try_units(cx, needle).map(|units| Some(Needle::Wide(units)))
        }
    }
}

fn view<'a>(cx: &'a Cx<'_>, string: StringId) -> UnitSlice<'a> {
    cx.heap.string(string).repr().view()
}

/// A search for one needle in one text. Both strings are rooted by the caller for as long as it is
/// used: a poll may collect.
pub(super) struct Search {
    text: StringId,
    needle: StringId,
    /// `None`: the needle cannot occur.
    prepared: Option<Needle>,
    /// The starts at which the needle would fit.
    starts: usize,
    length: usize,
}

impl Search {
    pub(super) fn new(cx: &mut Cx<'_>, text: StringId, needle: StringId) -> Result<Search, Throw> {
        let (size, length) = (cx.heap.string_len(text), cx.heap.string_len(needle));
        let starts = (size + 1).saturating_sub(length);
        let prepared = if starts == 0 {
            None
        } else {
            prepare(cx, text, needle)?
        };
        Ok(Search {
            text,
            needle,
            prepared,
            starts,
            length,
        })
    }

    fn step(&self, cx: &Cx<'_>, from: usize, to: usize, backwards: bool) -> Step {
        let needle = match &self.prepared {
            None => return Step::Nothing,
            Some(Needle::Stored) => view(cx, self.needle),
            Some(Needle::Wide(units)) => UnitSlice::TwoByte(units),
        };
        match (view(cx, self.text), needle) {
            (UnitSlice::OneByte(text), UnitSlice::OneByte(needle)) => {
                step(text, needle, from, to, backwards)
            }
            (UnitSlice::TwoByte(text), UnitSlice::TwoByte(needle)) => {
                step(text, needle, from, to, backwards)
            }
            _ => unreachable!("the needle has the text's width"),
        }
    }

    /// The first occurrence that starts at `from` or later. The lengths are the script's and the
    /// search is their product at worst, so it polls as it goes.
    pub(super) fn first(&self, cx: &mut Cx<'_>, from: usize) -> Result<Option<usize>, Throw> {
        if self.prepared.is_none() {
            return Ok(None);
        }
        if self.length == 0 {
            return Ok((from < self.starts).then_some(from));
        }
        let mut at = from;
        while at < self.starts {
            let stop = self.starts.min(at + CHUNK);
            match self.step(cx, at, stop, false) {
                Step::Found(found) => return Ok(Some(found)),
                Step::Miss(miss) => {
                    error::tick_n(cx, 1 + self.length / 64 + (miss - at) / 256)?;
                    at = miss + 1;
                }
                Step::Nothing => {
                    error::tick_n(cx, 1 + (stop - at) / 256)?;
                    at = stop;
                }
            }
        }
        Ok(None)
    }

    /// The last occurrence that starts at `from` or earlier.
    pub(super) fn last(&self, cx: &mut Cx<'_>, from: usize) -> Result<Option<usize>, Throw> {
        if self.prepared.is_none() {
            return Ok(None);
        }
        let mut end = self.starts.min(from + 1);
        if self.length == 0 {
            return Ok(Some(end - 1));
        }
        while end > 0 {
            let start = end.saturating_sub(CHUNK);
            match self.step(cx, start, end, true) {
                Step::Found(found) => return Ok(Some(found)),
                Step::Miss(miss) => {
                    error::tick_n(cx, 1 + self.length / 64 + (end - miss) / 256)?;
                    end = miss;
                }
                Step::Nothing => {
                    error::tick_n(cx, 1 + (end - start) / 256)?;
                    end = start;
                }
            }
        }
        Ok(None)
    }
}

/// Whether `needle` is at `start` of `text`.
pub(super) fn occurs_at(cx: &mut Cx<'_>, text: StringId, needle: StringId, start: usize) -> bool {
    let length = cx.heap.string_len(needle);
    if cx.heap.string_len(text) < start + length {
        return false;
    }
    cx.heap.vm.work(length);
    let range = start..start + length;
    match (view(cx, text), view(cx, needle)) {
        (UnitSlice::OneByte(text), UnitSlice::OneByte(needle)) => text[range] == *needle,
        (UnitSlice::TwoByte(text), UnitSlice::TwoByte(needle)) => text[range] == *needle,
        (UnitSlice::OneByte(_), UnitSlice::TwoByte(_)) => false,
        (UnitSlice::TwoByte(text), UnitSlice::OneByte(needle)) => {
            let pairs = text[range].iter().zip(needle);
            pairs
                .into_iter()
                .all(|(&unit, &byte)| unit == u16::from(byte))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every position in texts around the block size, against the plain definition.
    #[test]
    fn blocks_and_rests_find_what_a_plain_search_finds() {
        for size in [0_usize, 1, 31, 32, 33, 63, 64, 65, 100] {
            for place in 0..size {
                for length in [1_usize, 2, 3, 33] {
                    if place + length > size {
                        continue;
                    }
                    let mut text = alloc::vec![b'a'; size];
                    let mut needle = alloc::vec![b'a'; length];
                    text[place] = b'x';
                    needle[0] = b'x';
                    let starts = size - length + 1;
                    let expected = text.windows(length).position(|window| window == needle);
                    let found = |backwards| match step(&text, &needle, 0, starts, backwards) {
                        Step::Found(at) => Some(at),
                        Step::Miss(_) | Step::Nothing => None,
                    };
                    assert_eq!(found(false), expected, "{size} {place} {length}");
                    assert_eq!(found(true), expected, "{size} {place} {length}");
                }
            }
        }
    }

    #[test]
    fn the_scan_stops_at_the_nearest_candidate() {
        let text = b"ab..ab..ab";
        let near = |backwards| match step(text, b"ab", 0, 9, backwards) {
            Step::Found(at) => at,
            _ => usize::MAX,
        };
        assert_eq!((near(false), near(true)), (0, 8));
        let miss = |backwards| match step(b"axb ayb", b"a?b", 0, 5, backwards) {
            Step::Miss(at) => at,
            _ => usize::MAX,
        };
        assert_eq!((miss(false), miss(true)), (0, 4));
    }
}
