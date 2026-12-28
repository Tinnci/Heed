//! Bounded process-level timings. No identifiers, content, prompts or credentials.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};

pub const MAX_KEYS: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Err,
    Timeout,
    Cancelled,
}

impl Outcome {
    fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Err => 1,
            Self::Timeout => 2,
            Self::Cancelled => 3,
        }
    }

    fn is_error(self) -> bool {
        !matches!(self, Self::Ok)
    }
}

#[derive(Default)]
struct Sample {
    count: u64,
    errors: u64,
    total_us: u64,
    max_us: u64,
    buckets: [u64; 8],
    outcomes: [u64; 4],
}

#[derive(Default)]
struct State {
    samples: BTreeMap<&'static str, Sample>,
    dropped_keys: u64,
}

static METRICS: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
const LIMITS: [u64; 8] = [
    100,
    1000,
    10000,
    100000,
    1000000,
    10000000,
    100000000,
    u64::MAX,
];

pub fn observe(kind: &'static str, time: Duration) {
    observe_outcome(kind, time, Outcome::Ok);
}

pub fn observe_outcome(kind: &'static str, time: Duration, outcome: Outcome) {
    if let Ok(mut state) = METRICS.lock() {
        record_into(&mut state, kind, time, outcome, MAX_KEYS);
    }
}

fn record_into(
    state: &mut State,
    kind: &'static str,
    time: Duration,
    outcome: Outcome,
    max_keys: usize,
) {
    if !state.samples.contains_key(kind) && state.samples.len() >= max_keys {
        state.dropped_keys = state.dropped_keys.saturating_add(1);
        return;
    }
    let s = state.samples.entry(kind).or_default();
    let us = time.as_micros().min(u64::MAX as u128) as u64;
    s.count = s.count.saturating_add(1);
    if outcome.is_error() {
        s.errors = s.errors.saturating_add(1);
    }
    s.outcomes[outcome.index()] = s.outcomes[outcome.index()].saturating_add(1);
    s.total_us = s.total_us.saturating_add(us);
    s.max_us = s.max_us.max(us);
    let i = LIMITS.iter().position(|n| us <= *n).unwrap();
    s.buckets[i] = s.buckets[i].saturating_add(1);
}

pub fn snapshot() -> Value {
    let Ok(state) = METRICS.lock() else {
        return json!({});
    };
    json!({
        "scope": "process",
        "unit": "microseconds",
        "max_keys": MAX_KEYS,
        "dropped_keys": state.dropped_keys,
        "bucket_upper_bounds_us": [100, 1000, 10000, 100000, 1000000, 10000000, 100000000, null],
        "samples": state.samples.iter().map(|(k, s)| ((*k).to_owned(), json!({
            "count": s.count,
            "errors": s.errors,
            "outcomes": {
                "ok": s.outcomes[0],
                "err": s.outcomes[1],
                "timeout": s.outcomes[2],
                "cancelled": s.outcomes[3],
            },
            "total_us": s.total_us,
            "max_us": s.max_us,
            "buckets": s.buckets,
        }))).collect::<BTreeMap<_, _>>()
    })
}

pub struct Timer {
    kind: &'static str,
    started: std::time::Instant,
    default_outcome: Outcome,
    finished: bool,
}

impl Timer {
    /// RAII duration timer that records `Outcome::Ok` on drop unless `finish` is called.
    pub fn new(kind: &'static str) -> Self {
        Self {
            kind,
            started: std::time::Instant::now(),
            default_outcome: Outcome::Ok,
            finished: false,
        }
    }

    /// Alias for `Timer::new`.
    pub fn start(kind: &'static str) -> Self {
        Self::new(kind)
    }

    /// Fallible operation timer that records `Outcome::Err` on drop unless `finish` is called.
    pub fn track(kind: &'static str) -> Self {
        Self {
            kind,
            started: std::time::Instant::now(),
            default_outcome: Outcome::Err,
            finished: false,
        }
    }

    pub fn finish(mut self, outcome: Outcome) {
        self.finished = true;
        observe_outcome(self.kind, self.started.elapsed(), outcome);
    }
}

/// Returns a lightweight, lock-free snapshot of the current process resource
/// usage (memory RSS, peak RSS, CPU time, thread count, and open FD count).
pub fn process_snapshot() -> Value {
    let mut rss_bytes: Option<u64> = None;
    let mut peak_rss_bytes: Option<u64> = None;
    let mut user_cpu_us: Option<u64> = None;
    let mut sys_cpu_us: Option<u64> = None;
    let mut threads: Option<u64> = None;
    let mut open_fds: Option<u64> = None;

    #[cfg(target_os = "linux")]
    {
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("VmRSS:") {
                    rss_bytes = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(|kib| kib * 1024);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    peak_rss_bytes = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(|kib| kib * 1024);
                } else if let Some(rest) = line.strip_prefix("Threads:") {
                    threads = rest
                        .split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<u64>().ok());
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir("/proc/self/fd") {
            open_fds = Some(entries.count() as u64);
        }
    }

    #[cfg(unix)]
    {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `getrusage` writes only into the provided valid `rusage` struct.
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } == 0 {
            let usage = unsafe { usage.assume_init() };
            let tv_to_us = |tv: libc::timeval| -> Option<u64> {
                if tv.tv_sec < 0 || tv.tv_usec < 0 {
                    None
                } else {
                    Some((tv.tv_sec as u64) * 1_000_000 + (tv.tv_usec as u64))
                }
            };
            user_cpu_us = tv_to_us(usage.ru_utime);
            sys_cpu_us = tv_to_us(usage.ru_stime);
            if peak_rss_bytes.is_none() && usage.ru_maxrss > 0 {
                // Linux reports KiB; macOS/BSD report bytes.
                peak_rss_bytes = Some(if cfg!(target_os = "linux") {
                    (usage.ru_maxrss as u64) * 1024
                } else {
                    usage.ru_maxrss as u64
                });
            }
        }
    }

    let _ = (
        &mut rss_bytes,
        &mut peak_rss_bytes,
        &mut user_cpu_us,
        &mut sys_cpu_us,
        &mut threads,
        &mut open_fds,
    );

    json!({
        "rss_bytes": rss_bytes,
        "peak_rss_bytes": peak_rss_bytes,
        "user_cpu_us": user_cpu_us,
        "sys_cpu_us": sys_cpu_us,
        "threads": threads,
        "open_fds": open_fds,
    })
}

impl Drop for Timer {
    fn drop(&mut self) {
        if !self.finished {
            observe_outcome(self.kind, self.started.elapsed(), self.default_outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_outcome_split_and_dropped_keys() {
        let mut state = State::default();
        record_into(&mut state, "op_a", Duration::from_millis(2), Outcome::Ok, 2);
        record_into(
            &mut state,
            "op_a",
            Duration::from_millis(5),
            Outcome::Timeout,
            2,
        );
        record_into(
            &mut state,
            "op_a",
            Duration::from_millis(1),
            Outcome::Cancelled,
            2,
        );
        record_into(
            &mut state,
            "op_b",
            Duration::from_millis(1),
            Outcome::Err,
            2,
        );
        record_into(&mut state, "op_c", Duration::from_millis(1), Outcome::Ok, 2);

        let a = state.samples.get("op_a").unwrap();
        assert_eq!(a.count, 3);
        assert_eq!(a.errors, 2);
        assert_eq!(a.outcomes, [1, 0, 1, 1]);
        assert_eq!(state.samples.len(), 2);
        assert_eq!(state.dropped_keys, 1);
    }

    #[test]
    fn unfinished_tracked_timer_records_error_on_drop() {
        let key = "test_unfinished_tracked_timer";
        let before_err = snapshot()["samples"][key]["errors"].as_u64().unwrap_or(0);
        {
            let _t = Timer::track(key);
        }
        let after_err = snapshot()["samples"][key]["errors"].as_u64().unwrap_or(0);
        assert_eq!(after_err, before_err + 1);

        let ok_key = "test_finished_tracked_timer";
        let before_ok = snapshot()["samples"][ok_key]["outcomes"]["ok"]
            .as_u64()
            .unwrap_or(0);
        let t = Timer::track(ok_key);
        t.finish(Outcome::Ok);
        let after_ok = snapshot()["samples"][ok_key]["outcomes"]["ok"]
            .as_u64()
            .unwrap_or(0);
        assert_eq!(after_ok, before_ok + 1);
    }

    #[test]
    fn process_snapshot_reports_live_metrics_on_unix() {
        let snap = process_snapshot();
        #[cfg(target_os = "linux")]
        {
            assert!(snap["rss_bytes"].as_u64().unwrap_or(0) > 0);
            assert!(snap["peak_rss_bytes"].as_u64().unwrap_or(0) > 0);
            assert!(snap["threads"].as_u64().unwrap_or(0) >= 1);
            assert!(snap["open_fds"].as_u64().unwrap_or(0) >= 1);
        }
        #[cfg(unix)]
        {
            assert!(snap["user_cpu_us"].is_u64());
            assert!(snap["sys_cpu_us"].is_u64());
        }
    }
}
