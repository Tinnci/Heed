//! Nonblocking admission for the single expensive content worker.
//!
//! Cached reads bypass this scheduler. Callers retain CORE_BUSY/retry semantics;
//! there are no waiting request threads. Once backfill is observed, at most three
//! new interactive admissions may precede its next admission. Existing jobs are
//! not preempted, so this is an admission bound, not a wall-clock guarantee.
use std::sync::Mutex;

const INTERACTIVE_BURST: u8 = 3;

#[derive(Default)]
struct State {
    active: bool,
    background_pending: bool,
    interactive_burst: u8,
}

#[derive(Default)]
pub struct ContentScheduler {
    state: Mutex<State>,
}

pub struct Permit<'a> {
    scheduler: &'a ContentScheduler,
}

impl ContentScheduler {
    /// Clear a reservation when paused or when no eligible work remains.
    pub fn set_background_pending(&self, pending: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.background_pending = pending;
        if !pending {
            state.interactive_burst = 0;
        }
    }

    pub fn try_interactive(&self) -> Option<Permit<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active
            || (state.background_pending && state.interactive_burst >= INTERACTIVE_BURST)
        {
            return None;
        }
        state.active = true;
        if state.background_pending {
            state.interactive_burst += 1;
        }
        Some(Permit { scheduler: self })
    }

    pub fn try_background(&self) -> Option<Permit<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active || !state.background_pending {
            return None;
        }
        state.active = true;
        state.interactive_burst = 0;
        Some(Permit { scheduler: self })
    }

    /// Shutdown must observe worker activity without consuming a priority turn.
    pub fn try_idle(&self) -> Option<Permit<'_>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.active {
            return None;
        }
        state.active = true;
        Some(Permit { scheduler: self })
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.scheduler
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active = false;
    }
}
