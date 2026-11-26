//! Clock sources for the guest.
//!
//! The kernel uses WASI clocks as its clocksource (there is no vDSO), so this
//! is a hot path.  `CLOCK_REALTIME` maps to the host wall clock;
//! `CLOCK_MONOTONIC`, `CLOCK_PROCESS_CPUTIME_ID` and
//! `CLOCK_THREAD_CPUTIME_ID` all map to the host's monotonic clock, exactly as
//! `js/core/wasi.ts:375-390` does (the kernel is the only thread, so process
//! and thread CPU time are monotonic).

use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock and monotonic clock sources.
#[derive(Debug)]
pub struct Clock {
    start: Instant,
    /// Added to the monotonic clock, in nanoseconds.  Reserved for snapshot
    /// restore (a restored guest must not see time go backwards); always 0 in
    /// this runtime.
    mono_offset_ns: Mutex<i64>,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock {
    /// Create a clock anchored at now.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            mono_offset_ns: Mutex::new(0),
        }
    }

    /// Monotonic nanoseconds since the clock was created.
    pub fn monotonic_ns(&self) -> u64 {
        let base = self.start.elapsed().as_nanos() as i64;
        let offset = *self
            .mono_offset_ns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (base + offset).max(0) as u64
    }

    /// Wall-clock nanoseconds since the Unix epoch.
    pub fn realtime_ns(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }

    /// Move the guest's monotonic clock forward (snapshot restore support).
    pub fn advance_ns(&self, ns: i64) {
        let mut offset = self
            .mono_offset_ns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *offset += ns;
    }
}
