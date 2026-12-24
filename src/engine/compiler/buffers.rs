//! The buffers of a function's compilation, for the next one on the thread.
//!
//! A page compiles thousands of functions, each at its first call. The lists
//! that one needs are longer than what the allocator hands out quickly, and
//! growing them from nothing for every function took a good part of its
//! compilation.

use std::cell::Cell;

use super::lexer::Span;
use super::model::ir::SpannedIrOp;

/// The most elements that a buffer has room for when it is kept: a large
/// function leaves nothing behind.
pub(super) const LARGEST: usize = 4096;

thread_local! {
    static OPS: Cell<Vec<SpannedIrOp>> = const { Cell::new(Vec::new()) };
    static SPANS: Cell<Vec<Span>> = const { Cell::new(Vec::new()) };
}

/// Empty lists of operations and of their spans.
pub(super) fn take() -> (Vec<SpannedIrOp>, Vec<Span>) {
    (OPS.take(), SPANS.take())
}

/// Keeps each of them that has more room than what is kept already.
pub(super) fn keep(ops: Vec<SpannedIrOp>, spans: Vec<Span>) {
    OPS.with(|kept| keep_larger(kept, ops));
    SPANS.with(|kept| keep_larger(kept, spans));
}

fn keep_larger<T>(kept: &Cell<Vec<T>>, mut buffer: Vec<T>) {
    let other = kept.take();
    if buffer.capacity() > LARGEST || buffer.capacity() <= other.capacity() {
        buffer = other;
    }
    buffer.clear();
    kept.set(buffer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::code::debug::DebugInfoMode;
    use crate::engine::compiler::cached_script;

    #[test]
    fn the_larger_buffer_is_kept_but_not_a_large_one() {
        let kept = Cell::new(Vec::new());
        let left = |buffer: Vec<u8>| {
            keep_larger(&kept, buffer);
            let left = kept.take();
            assert!(left.is_empty());
            let capacity = left.capacity();
            kept.set(left);
            capacity
        };
        assert_eq!(left(vec![1; 40]), 40);
        assert_eq!(left(vec![1; 20]), 40);
        assert_eq!(left(vec![1; LARGEST + 1]), 40);
        assert_eq!(left(vec![1; 60]), 60);
    }

    #[test]
    fn what_was_compiled_before_does_not_matter() {
        let source = b"function f(a) { let b = a?.x; for (const c of b) { g(() => c + a) } }";
        let compiled = || {
            let script = cached_script(source, "a.js", DebugInfoMode::Full, false);
            format!("{:?}", script.unwrap())
        };
        let first = compiled();
        let (ops, spans) = take();
        assert!(ops.is_empty() && ops.capacity() > 0 && spans.is_empty());
        keep(ops, spans);
        assert_eq!(first, compiled());
        // One that ends in an error.
        assert!(cached_script(b"f(a, b, let c)", "a.js", DebugInfoMode::Full, false).is_err());
        assert_eq!(first, compiled());
    }
}
