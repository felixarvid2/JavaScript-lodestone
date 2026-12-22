//! The memory binary: the same tasks with every allocation counted, QuickJS's too.

use cap::Cap;
use peakmem_alloc::{PeakMemAlloc, PeakMemAllocTrait};
use std::alloc::System;

static PEAK: PeakMemAlloc<System> = PeakMemAlloc::system();

#[global_allocator]
static HEAP: Cap<&PeakMemAlloc<System>> = Cap::new(&PEAK, usize::MAX);

struct Counter;

impl lode_bench::Heap for Counter {
    fn current(&self) -> usize {
        HEAP.allocated()
    }
    fn reset_peak(&self) {
        PEAK.reset_peak_memory();
    }
    fn peak_since_reset(&self) -> usize {
        PEAK.get_peak_memory()
    }
}

fn main() {
    lode_bench::main(Some(&Counter));
}
