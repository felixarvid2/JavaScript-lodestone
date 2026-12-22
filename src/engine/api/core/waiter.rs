//! Process-wide sequentially-consistent ordering and waiter coordination.
//!
//! The coordinator deliberately stores no runtime, heap, object, or backing
//! handles. A waiter location is only a stable shared-backing identity plus an
//! absolute byte offset, so a blocked thread keeps its backing alive through
//! the caller's local access token without creating a process-global heap
//! edge. Every operation takes the coordinator before entering a backing byte
//! leaf, establishing the fixed coordinator -> backing lock order.

use core::time::Duration;
use oxide_core::vm::waiter::{AsyncStart, WaitLocation, WaitOutcome, Waiter};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Instant;

static ATOMIC_COORDINATOR: Mutex<AtomicCoordinator> = Mutex::new(AtomicCoordinator::new());

pub(super) struct ProcessWaiter;

impl ProcessWaiter {
    pub(super) fn shared() -> &'static dyn Waiter {
        static SHARED: ProcessWaiter = ProcessWaiter;
        &SHARED
    }
}

struct WaiterRegistration {
    id: u64,
    location: WaitLocation,
    signal: Signal,
}

/// How a waiter learns that it was notified.
enum Signal {
    /// A blocked thread.
    Thread(Arc<Condvar>),
    /// `Atomics.waitAsync`, with when it times out.
    Async(Option<Instant>),
}

/// Wakes the threads that sleep on their asynchronous waits.
static ASYNC_NOTIFIED: Condvar = Condvar::new();

impl Signal {
    #[cfg(test)]
    fn wake_handle(&self) -> Arc<Condvar> {
        match self {
            Self::Thread(signal) => Arc::clone(signal),
            Self::Async(_) => unreachable!("a blocked thread's waiter"),
        }
    }

    fn wake(&self) {
        match self {
            Self::Thread(signal) => signal.notify_one(),
            Self::Async(_) => ASYNC_NOTIFIED.notify_all(),
        }
    }
}

struct AtomicCoordinator {
    next_waiter_id: u64,
    waiters: VecDeque<WaiterRegistration>,
}

impl AtomicCoordinator {
    const fn new() -> Self {
        Self {
            next_waiter_id: 1,
            waiters: VecDeque::new(),
        }
    }

    fn allocate_waiter_id(&mut self) -> u64 {
        loop {
            let id = self.next_waiter_id;
            self.next_waiter_id = self.next_waiter_id.wrapping_add(1);
            if !self.waiters.iter().any(|waiter| waiter.id == id) {
                return id;
            }
        }
    }

    fn contains(&self, id: u64) -> bool {
        self.waiters.iter().any(|waiter| waiter.id == id)
    }

    /// When asynchronous wait `id` times out, if it does.
    fn deadline(&self, id: u64) -> Option<Instant> {
        match self.waiters.iter().find(|waiter| waiter.id == id)?.signal {
            Signal::Async(deadline) => deadline,
            Signal::Thread(_) => None,
        }
    }

    fn remove(&mut self, id: u64) -> Option<WaiterRegistration> {
        let index = self.waiters.iter().position(|waiter| waiter.id == id)?;
        self.waiters.remove(index)
    }
}

fn lock_coordinator() -> MutexGuard<'static, AtomicCoordinator> {
    // The queue remains structurally valid if a byte-leaf callback panics, so
    // a poisoned gate can be recovered instead of disabling all future atomic
    // operations in the process.
    ATOMIC_COORDINATOR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Waiter for ProcessWaiter {
    fn seq_cst(&self, operation: &mut dyn FnMut()) {
        let _coordinator = lock_coordinator();
        operation();
    }

    fn wait(
        &self,
        location: WaitLocation,
        timeout: Option<Duration>,
        compare: &mut dyn FnMut() -> bool,
    ) -> WaitOutcome {
        let mut coordinator = lock_coordinator();
        if !compare() {
            return WaitOutcome::NotEqual;
        }

        let id = coordinator.allocate_waiter_id();
        let signal = Arc::new(Condvar::new());
        coordinator.waiters.push_back(WaiterRegistration {
            id,
            location,
            signal: Signal::Thread(Arc::clone(&signal)),
        });

        match timeout {
            None => {
                while coordinator.contains(id) {
                    coordinator = signal
                        .wait(coordinator)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                WaitOutcome::Ok
            }
            Some(timeout) => {
                let started = Instant::now();
                let mut remaining = timeout;
                loop {
                    let (next, timeout_result) = signal
                        .wait_timeout(coordinator, remaining)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    coordinator = next;
                    if !coordinator.contains(id) {
                        // `notify` removed this registration first, even if the
                        // host clock expired concurrently with the wakeup.
                        return WaitOutcome::Ok;
                    }

                    let elapsed = started.elapsed();
                    if timeout_result.timed_out() || elapsed >= timeout {
                        // The timeout won while holding the same mutex used by
                        // `notify`. Removal here prevents a stale registration and
                        // makes the outcome independent of a later notification.
                        let removed = coordinator.remove(id);
                        debug_assert!(removed.is_some(), "timed-out waiter remained discoverable");
                        return WaitOutcome::TimedOut;
                    }

                    // A non-target notification or host spurious wakeup must not
                    // extend the requested timeout or complete the wait.
                    remaining = timeout.saturating_sub(elapsed);
                }
            }
        }
    }

    fn notify(&self, location: WaitLocation, count: usize) -> usize {
        let mut coordinator = lock_coordinator();
        let mut notified = 0;
        let mut index = 0;
        while notified < count && index < coordinator.waiters.len() {
            if coordinator.waiters[index].location == location {
                let waiter = coordinator
                    .waiters
                    .remove(index)
                    .expect("indexed waiter must remain in the coordinator queue");
                waiter.signal.wake();
                notified += 1;
            } else {
                index += 1;
            }
        }
        notified
    }

    fn wait_async(
        &self,
        location: WaitLocation,
        timeout: Option<Duration>,
        compare: &mut dyn FnMut() -> bool,
    ) -> AsyncStart {
        let mut coordinator = lock_coordinator();
        if !compare() {
            return AsyncStart::NotEqual;
        }
        if timeout == Some(Duration::ZERO) {
            return AsyncStart::TimedOut;
        }
        let id = coordinator.allocate_waiter_id();
        // A timeout past the clock's range never comes.
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        coordinator.waiters.push_back(WaiterRegistration {
            id,
            location,
            signal: Signal::Async(deadline),
        });
        AsyncStart::Pending(id)
    }

    fn poll_async(&self, id: u64) -> Option<WaitOutcome> {
        let mut coordinator = lock_coordinator();
        if !coordinator.contains(id) {
            return Some(WaitOutcome::Ok);
        }
        let deadline = coordinator.deadline(id)?;
        (Instant::now() >= deadline).then(|| {
            coordinator.remove(id);
            WaitOutcome::TimedOut
        })
    }

    fn block_async(&self, ids: &[u64], limit: Option<Duration>) {
        let end = limit.and_then(|limit| Instant::now().checked_add(limit));
        let mut coordinator = lock_coordinator();
        loop {
            if ids.iter().any(|&id| !coordinator.contains(id)) {
                return;
            }
            let wake = ids
                .iter()
                .filter_map(|&id| coordinator.deadline(id))
                .chain(end)
                .min();
            coordinator = match wake {
                Some(wake) => {
                    let now = Instant::now();
                    if now >= wake {
                        return;
                    }
                    ASYNC_NOTIFIED
                        .wait_timeout(coordinator, wake - now)
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0
                }
                None => ASYNC_NOTIFIED
                    .wait(coordinator)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            };
        }
    }

    fn cancel_async(&self, id: u64) {
        lock_coordinator().remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessWaiter, WaitLocation, WaitOutcome, Waiter};
    use core::sync::atomic::{AtomicU64, Ordering};
    use core::time::Duration;
    use std::sync::mpsc;

    static NEXT_TEST_BACKING_ID: AtomicU64 = AtomicU64::new(u64::MAX / 2);

    fn location(byte_offset: usize) -> WaitLocation {
        WaitLocation::new(
            NEXT_TEST_BACKING_ID.fetch_add(1, Ordering::Relaxed),
            byte_offset,
        )
    }

    #[test]
    fn failed_comparison_never_registers_a_waiter() {
        let location = location(4);
        let outcome = ProcessWaiter.wait(location, None, &mut || false);
        assert_eq!(outcome, WaitOutcome::NotEqual);
        assert_eq!(ProcessWaiter.notify(location, usize::MAX), 0);
    }

    #[test]
    fn notification_cannot_race_between_comparison_and_registration() {
        let location = location(8);
        let (compared_tx, compared_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ProcessWaiter.wait(location, None, &mut || {
                compared_tx.send(()).unwrap();
                true
            })
        });

        compared_rx.recv().unwrap();
        assert_eq!(ProcessWaiter.notify(location, 1), 1);
        assert_eq!(worker.join().unwrap(), WaitOutcome::Ok);
        assert_eq!(ProcessWaiter.notify(location, 1), 0);
    }

    #[test]
    fn maximum_duration_wait_can_be_notified_and_removes_its_registration() {
        let location = location(8);
        let (compared_tx, compared_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ProcessWaiter.wait(location, Some(Duration::MAX), &mut || {
                compared_tx.send(()).unwrap();
                true
            })
        });

        compared_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(ProcessWaiter.notify(location, 1), 1);
        assert_eq!(worker.join().unwrap(), WaitOutcome::Ok);
        assert_eq!(ProcessWaiter.notify(location, 1), 0);
    }

    #[test]
    fn timeout_removes_the_registration() {
        let location = location(12);
        assert_eq!(
            ProcessWaiter.wait(location, Some(Duration::from_millis(1)), &mut || true),
            WaitOutcome::TimedOut
        );
        assert_eq!(ProcessWaiter.notify(location, 1), 0);
    }

    #[test]
    fn notify_observes_fifo_order_and_count() {
        let location = location(16);
        let (result_tx, result_rx) = mpsc::channel();
        let mut workers = Vec::new();

        for sequence in 0..3 {
            let (compared_tx, compared_rx) = mpsc::channel();
            let result_tx = result_tx.clone();
            workers.push(std::thread::spawn(move || {
                let outcome = ProcessWaiter.wait(location, None, &mut || {
                    compared_tx.send(()).unwrap();
                    true
                });
                result_tx.send((sequence, outcome)).unwrap();
            }));
            // Starting each successor only after its predecessor compared
            // fixes the registration order under the coordinator mutex.
            compared_rx.recv().unwrap();
        }
        drop(result_tx);

        assert_eq!(ProcessWaiter.notify(location, 1), 1);
        assert_eq!(result_rx.recv().unwrap(), (0, WaitOutcome::Ok));
        assert_eq!(ProcessWaiter.notify(location, 2), 2);

        let mut remaining = [result_rx.recv().unwrap(), result_rx.recv().unwrap()];
        remaining.sort_by_key(|(sequence, _)| *sequence);
        assert_eq!(remaining, [(1, WaitOutcome::Ok), (2, WaitOutcome::Ok)]);
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(ProcessWaiter.notify(location, usize::MAX), 0);
    }

    #[test]
    fn offsets_and_backings_partition_waiter_locations() {
        let backing_id = NEXT_TEST_BACKING_ID.fetch_add(1, Ordering::Relaxed);
        let first = WaitLocation::new(backing_id, 20);
        let same_backing_other_offset = WaitLocation::new(backing_id, 24);
        let other_backing_same_offset = location(20);
        let (compared_tx, compared_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let outcome = ProcessWaiter.wait(first, None, &mut || {
                compared_tx.send(()).unwrap();
                true
            });
            result_tx.send(outcome).unwrap();
        });

        compared_rx.recv().unwrap();
        assert_eq!(ProcessWaiter.notify(same_backing_other_offset, 1), 0);
        assert_eq!(ProcessWaiter.notify(other_backing_same_offset, 1), 0);
        assert!(result_rx.recv_timeout(Duration::from_millis(5)).is_err());

        // Notify the waiter's condition variable without removing its queue
        // predicate, explicitly simulating a host spurious wakeup.
        let signal = {
            let coordinator = super::lock_coordinator();
            coordinator
                .waiters
                .iter()
                .find(|waiter| waiter.location == first)
                .unwrap()
                .signal
                .wake_handle()
        };
        signal.notify_one();
        assert!(result_rx.recv_timeout(Duration::from_millis(5)).is_err());

        assert_eq!(ProcessWaiter.notify(first, 1), 1);
        assert_eq!(result_rx.recv().unwrap(), WaitOutcome::Ok);
        worker.join().unwrap();
    }

    #[test]
    fn timeout_notify_race_has_one_winner_and_leaves_no_registration() {
        for iteration in 0..32 {
            let location = location(28);
            let (compared_tx, compared_rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                ProcessWaiter.wait(location, Some(Duration::from_millis(1)), &mut || {
                    compared_tx.send(()).unwrap();
                    true
                })
            });

            compared_rx.recv().unwrap();
            let notifier = std::thread::spawn(move || {
                if iteration % 2 == 1 {
                    std::thread::sleep(Duration::from_millis(1));
                }
                ProcessWaiter.notify(location, 1)
            });
            let outcome = worker.join().unwrap();
            let notified = notifier.join().unwrap();
            assert!(matches!(
                (notified, outcome),
                (1, WaitOutcome::Ok) | (0, WaitOutcome::TimedOut)
            ));
            assert_eq!(ProcessWaiter.notify(location, usize::MAX), 0);
        }
    }

    #[test]
    fn seq_cst_gate_recovers_after_poison() {
        let _ = std::thread::spawn(|| {
            ProcessWaiter.seq_cst(&mut || panic!("poison test"));
        })
        .join();
        let mut result = 0;
        ProcessWaiter.seq_cst(&mut || result = 42);
        assert_eq!(result, 42);
    }

    #[test]
    fn shared_capabilities_coordinate_the_same_wait_queue() {
        let waiter = ProcessWaiter::shared();
        let notifier = ProcessWaiter::shared();
        let location = location(32);
        let (compared_tx, compared_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            waiter.wait(location, None, &mut || {
                compared_tx.send(()).unwrap();
                true
            })
        });

        compared_rx.recv().unwrap();
        assert_eq!(notifier.notify(location, 1), 1);
        assert_eq!(worker.join().unwrap(), WaitOutcome::Ok);
        assert_eq!(notifier.notify(location, 1), 0);
    }
}
