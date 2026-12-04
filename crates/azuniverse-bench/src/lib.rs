//! Service-independent load measurement. The caller owns workload, readiness and process
//! lifecycle. Compare runs only on equivalent workloads, settings and hardware.

mod compare;
mod process;
mod runner;

pub use compare::{ComparisonReport, Criterion, MetricResult, Resources, Verdict};
pub use process::{StartupError, measure_startup, process_rss_bytes};
pub use runner::{Operation, Phase, RunConfig, RunError, RunReport, run};

use serde::Serialize;

/// Upper bound for exact (unbucketed) latency storage and total operations per phase.
pub const MAX_OPERATIONS: usize = 1_000_000;

/// Successful operation latencies in nanoseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Latencies {
    pub min_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
}

/// Summarize exact nanosecond samples using nearest rank. Returns `None` for no samples
/// and sorts the supplied slice in place.
pub fn latencies(samples_ns: &mut [u64]) -> Option<Latencies> {
    if samples_ns.is_empty() {
        return None;
    }
    samples_ns.sort_unstable();
    let rank = |percent: usize| {
        let len = samples_ns.len();
        let rank = (len / 100) * percent + ((len % 100) * percent).div_ceil(100);
        samples_ns[rank - 1]
    };
    Some(Latencies {
        min_ns: samples_ns[0],
        p50_ns: rank(50),
        p95_ns: rank(95),
        p99_ns: rank(99),
        max_ns: samples_ns[samples_ns.len() - 1],
    })
}
