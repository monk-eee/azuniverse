use std::{
    error::Error,
    fmt,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use serde::Serialize;
use tokio::{
    task::JoinSet,
    time::{Instant, timeout_at},
};

use crate::{Latencies, MAX_OPERATIONS, latencies};

const MAX_WORKERS: usize = 1024;
const MAX_DURATION: Duration = Duration::from_secs(86_400);

#[derive(Debug, Clone, Copy)]
pub struct RunConfig {
    pub concurrency: usize,
    pub warmup_per_worker: usize,
    pub max_iterations: usize,
    /// Applied independently to warmup and measurement. The first budget exhausted
    /// stops the measured phase. Workloads must yield and be safe to cancel.
    pub max_duration: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Warmup,
    Measured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    pub phase: Phase,
    pub worker: usize,
    /// Per-worker in warmup; unique across all workers in measurement.
    pub iteration: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunError {
    InvalidBudget,
    WorkerFailed(Phase),
    WarmupIncomplete,
    TimingOverflow,
}

impl fmt::Display for RunError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidBudget => {
                out.write_str("worker count, operation count or duration is outside bounds")
            }
            Self::WorkerFailed(phase) => {
                write!(out, "benchmark worker did not join during {phase:?}")
            }
            Self::WarmupIncomplete => {
                out.write_str("warmup could not finish within its time budget")
            }
            Self::TimingOverflow => out.write_str("measurement does not fit in nanoseconds"),
        }
    }
}

impl Error for RunError {}

/// Workload errors and deadline cancellations are separate from successful samples.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunReport {
    pub(crate) concurrency: usize,
    pub(crate) succeeded: usize,
    warmup_errors: usize,
    workload_errors: usize,
    timed_out: usize,
    pub(crate) elapsed_ns: u64,
    pub(crate) latencies: Option<Latencies>,
    ops_per_second: Option<f64>,
}

impl RunReport {
    pub fn succeeded(&self) -> usize {
        self.succeeded
    }
    pub fn warmup_errors(&self) -> usize {
        self.warmup_errors
    }
    pub fn workload_errors(&self) -> usize {
        self.workload_errors
    }
    pub fn timed_out(&self) -> usize {
        self.timed_out
    }
    pub fn elapsed_ns(&self) -> u64 {
        self.elapsed_ns
    }
    pub fn latencies(&self) -> Option<Latencies> {
        self.latencies
    }
    pub fn ops_per_second(&self) -> Option<f64> {
        self.ops_per_second
    }
}

#[derive(Default)]
struct Batch {
    samples: Vec<u64>,
    completed: usize,
    errors: usize,
    timed_out: usize,
}

/// Runs an async workload on Tokio. Warmup finishes before any measured operation starts.
/// The closure's error values are neither stored nor logged. Dropping the runner aborts
/// its worker tasks; do not detach work or block inside the workload.
pub async fn run<F, Fut, E>(config: RunConfig, workload: F) -> Result<RunReport, RunError>
where
    F: Fn(Operation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
{
    if !(1..=MAX_WORKERS).contains(&config.concurrency)
        || !(1..=MAX_OPERATIONS).contains(&config.max_iterations)
        || config.warmup_per_worker > MAX_OPERATIONS / config.concurrency
        || config.max_duration.is_zero()
        || config.max_duration > MAX_DURATION
    {
        return Err(RunError::InvalidBudget);
    }
    let workload = Arc::new(workload);
    let warmup_errors = if config.warmup_per_worker > 0 {
        let (warmup, _) = batch(config, Phase::Warmup, Arc::clone(&workload)).await?;
        if warmup.completed != config.concurrency * config.warmup_per_worker {
            return Err(RunError::WarmupIncomplete);
        }
        warmup.errors
    } else {
        0
    };
    let (mut measured, elapsed_ns) = batch(config, Phase::Measured, workload).await?;
    let succeeded = measured.samples.len();
    Ok(RunReport {
        concurrency: config.concurrency,
        succeeded,
        warmup_errors,
        workload_errors: measured.errors,
        timed_out: measured.timed_out,
        elapsed_ns,
        latencies: latencies(&mut measured.samples),
        ops_per_second: (elapsed_ns > 0).then_some(succeeded as f64 * 1e9 / elapsed_ns as f64),
    })
}

async fn batch<F, Fut, E>(
    config: RunConfig,
    phase: Phase,
    workload: Arc<F>,
) -> Result<(Batch, u64), RunError>
where
    F: Fn(Operation) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
{
    #![expect(
        clippy::disallowed_methods,
        reason = "a benchmark measures real latency on the host's monotonic clock"
    )]
    let start = Instant::now();
    let deadline = start
        .checked_add(config.max_duration)
        .ok_or(RunError::InvalidBudget)?;
    let next = Arc::new(AtomicUsize::new(0));
    let mut tasks = JoinSet::new();
    for worker in 0..config.concurrency {
        let workload = Arc::clone(&workload);
        let next = Arc::clone(&next);
        tasks.spawn(async move {
            let mut result = Batch::default();
            loop {
                tokio::task::consume_budget().await;
                let iteration = match phase {
                    Phase::Warmup if result.completed < config.warmup_per_worker => {
                        result.completed
                    }
                    Phase::Measured => {
                        let iteration = next.fetch_add(1, Ordering::Relaxed);
                        if iteration >= config.max_iterations {
                            break;
                        }
                        iteration
                    }
                    Phase::Warmup => break,
                };
                let started = Instant::now();
                if started >= deadline {
                    break;
                }
                let operation = Operation {
                    phase,
                    worker,
                    iteration,
                };
                let outcome = timeout_at(deadline, async { workload(operation).await }).await;
                let ended = Instant::now();
                match outcome {
                    Ok(result_value) if ended < deadline => {
                        result.completed += 1;
                        if result_value.is_err() {
                            result.errors += 1;
                        } else if phase == Phase::Measured {
                            result.samples.push(nanos(ended - started)?);
                        }
                    }
                    _ => {
                        result.timed_out += 1;
                        break;
                    }
                }
            }
            Ok::<_, RunError>((result, Instant::now()))
        });
    }
    let mut total = Batch::default();
    let mut end = start;
    while let Some(joined) = tasks.join_next().await {
        let (mut worker, finished) = joined.map_err(|_| RunError::WorkerFailed(phase))??;
        end = end.max(finished);
        total.completed += worker.completed;
        total.errors += worker.errors;
        total.timed_out += worker.timed_out;
        total.samples.append(&mut worker.samples);
    }
    Ok((total, nanos(end - start)?))
}

fn nanos(duration: Duration) -> Result<u64, RunError> {
    u64::try_from(duration.as_nanos()).map_err(|_| RunError::TimingOverflow)
}
