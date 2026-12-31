//! Bounded synchronization barrier with automatic cancellation on early exit (`R18`).

use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

use super::TestResult;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

struct GateState {
    arrived: usize,
    generation: usize,
    cancelled: bool,
}

pub struct BoundedBarrier {
    parties: usize,
    state: Mutex<GateState>,
    cv: Condvar,
}

pub struct CancelGuard {
    barrier: Arc<BoundedBarrier>,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        self.barrier.cancel();
    }
}

impl BoundedBarrier {
    pub fn new(parties: usize) -> Arc<Self> {
        Arc::new(Self {
            parties,
            state: Mutex::new(GateState {
                arrived: 0,
                generation: 0,
                cancelled: false,
            }),
            cv: Condvar::new(),
        })
    }

    pub fn cancel_guard(self: &Arc<Self>) -> CancelGuard {
        CancelGuard {
            barrier: Arc::clone(self),
        }
    }

    pub fn cancel(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.cancelled = true;
        self.cv.notify_all();
    }

    pub fn wait(&self) -> TestResult {
        let deadline = Instant::now() + DEFAULT_TIMEOUT;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.cancelled {
            return Err("BoundedBarrier cancelled before arrival".into());
        }
        let my_gen = guard.generation;
        guard.arrived += 1;
        if guard.arrived >= self.parties {
            guard.arrived = 0;
            guard.generation += 1;
            self.cv.notify_all();
            return Ok(());
        }
        while guard.generation == my_gen {
            if guard.cancelled {
                return Err("BoundedBarrier cancelled while waiting".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                guard.cancelled = true;
                self.cv.notify_all();
                return Err("BoundedBarrier timed out waiting for peer".into());
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
        Ok(())
    }
}
