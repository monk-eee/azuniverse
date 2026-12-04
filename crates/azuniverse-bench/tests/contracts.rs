#![allow(clippy::unwrap_used)]

use std::{
    future,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use azuniverse_bench::{
    ComparisonReport, Criterion, Latencies, Phase, Resources, RunConfig, RunError, RunReport,
    StartupError, Verdict, latencies, measure_startup, process_rss_bytes, run,
};
use tokio::{sync::Barrier, time::sleep};

fn config(concurrency: usize, max_iterations: usize) -> RunConfig {
    RunConfig {
        concurrency,
        max_iterations,
        warmup_per_worker: 0,
        max_duration: Duration::from_secs(10),
    }
}

#[test]
fn nearest_rank_preserves_exact_nanoseconds() {
    let mut samples: Vec<_> = (1..=100).rev().map(|rank| 1_000 + 3 * rank).collect();
    assert_eq!(
        latencies(&mut samples),
        Some(Latencies {
            min_ns: 1_003,
            p50_ns: 1_150,
            p95_ns: 1_285,
            p99_ns: 1_297,
            max_ns: 1_300,
        })
    );
    assert_eq!(latencies(&mut [3, 0, 9]).unwrap().p50_ns, 3);
    assert_eq!(latencies(&mut [3, 0, 9]).unwrap().p95_ns, 9);
    assert_eq!(latencies(&mut []), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_eight_and_thirty_two_clients_overlap_and_respect_the_global_budget() {
    for workers in [1, 8, 32] {
        let warmup = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(workers));
        let report = run(
            RunConfig {
                warmup_per_worker: 2,
                ..config(workers, workers * 2)
            },
            {
                let warmup = Arc::clone(&warmup);
                let calls = Arc::clone(&calls);
                move |operation| {
                    let warmup = Arc::clone(&warmup);
                    let calls = Arc::clone(&calls);
                    let barrier = Arc::clone(&barrier);
                    async move {
                        if operation.phase == Phase::Warmup {
                            warmup.fetch_add(1, Ordering::SeqCst);
                            return Ok(());
                        }
                        assert_eq!(warmup.load(Ordering::SeqCst), workers * 2);
                        calls.fetch_add(1, Ordering::SeqCst);
                        if operation.iteration < workers {
                            barrier.wait().await;
                        }
                        if operation.iteration == 0 {
                            Err(())
                        } else {
                            Ok(())
                        }
                    }
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), workers * 2);
        assert_eq!(report.succeeded(), workers * 2 - 1);
        assert_eq!(report.workload_errors(), 1);
        assert_eq!(report.timed_out(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn deadline_cancels_pending_operations_and_warmup_has_its_own_budget() {
    let settings = RunConfig {
        max_duration: Duration::from_millis(5),
        ..config(8, 100)
    };
    let report = run(settings, |_| future::pending::<Result<(), ()>>())
        .await
        .unwrap();
    assert_eq!(report.succeeded(), 0);
    assert_eq!(report.timed_out(), 8);
    assert_eq!(report.workload_errors(), 0);
    assert_eq!(report.latencies(), None);
    assert_eq!(
        run(
            RunConfig {
                warmup_per_worker: 1,
                ..settings
            },
            |_| future::pending::<Result<(), ()>>()
        )
        .await,
        Err(RunError::WarmupIncomplete)
    );
    assert_eq!(
        run(config(0, 1), |_| future::ready(Ok::<_, ()>(()))).await,
        Err(RunError::InvalidBudget)
    );
}

async fn single_sample(milliseconds: u64) -> RunReport {
    run(config(1, 1), move |_| async move {
        sleep(Duration::from_millis(milliseconds)).await;
        Ok::<_, ()>(())
    })
    .await
    .unwrap()
}

#[tokio::test(start_paused = true)]
async fn comparison_enforces_exact_five_percent_and_four_times_boundaries() {
    let baseline = single_sample(4).await;
    let candidate = single_sample(1).await;
    let resources = Resources {
        startup_ns: Some(100_000),
        rss_bytes: None,
    };
    for (startup_ns, expected) in [
        (95_000, true),
        (105_000, true),
        (94_999, false),
        (105_001, false),
    ] {
        let comparison = ComparisonReport::compare(
            &baseline,
            resources,
            &baseline,
            Resources {
                startup_ns: Some(startup_ns),
                ..resources
            },
            Criterion::WithinBasisPoints(500),
        );
        assert_eq!(comparison.passed(), expected);
        assert!(
            comparison
                .metrics()
                .iter()
                .any(|row| row.metric == "RSS (bytes)" && row.verdict == Verdict::NotMeasured)
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&comparison.to_json().unwrap()).unwrap()["passed"],
            expected
        );
        assert!(comparison.to_markdown().contains("| Startup (ns) |"));
    }
    let four = Criterion::MinimumThroughputRatio(NonZeroU32::new(4).unwrap());
    let comparison = ComparisonReport::compare(&baseline, resources, &candidate, resources, four);
    assert!(comparison.passed());
    assert_eq!(comparison.metrics()[0].ratio, Some(4.0));
    assert!(
        !ComparisonReport::compare(
            &baseline,
            resources,
            &single_sample(2).await,
            resources,
            four
        )
        .passed()
    );
    assert!(
        !ComparisonReport::compare(
            &baseline,
            resources,
            &candidate,
            resources,
            Criterion::WithinBasisPoints(500),
        )
        .passed()
    );
}

#[tokio::test(start_paused = true)]
async fn startup_measures_readiness_and_preserves_launch_errors() {
    let max_wait = Duration::from_millis(100);
    let ready_delay = Duration::from_millis(3);
    let (ready, elapsed) = measure_startup(max_wait, || async {
        sleep(ready_delay).await;
        Ok::<_, ()>(7)
    })
    .await
    .unwrap();
    assert_eq!((ready, elapsed), (7, ready_delay));
    assert_eq!(
        measure_startup(max_wait, future::pending::<Result<(), ()>>).await,
        Err(StartupError::TimedOut)
    );
    assert_eq!(
        measure_startup(max_wait, || future::ready(Err::<(), _>("failed"))).await,
        Err(StartupError::LaunchOrReadiness("failed"))
    );
}

#[test]
fn rss_samples_only_the_requested_process() {
    if cfg!(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows"
    )) {
        assert!(process_rss_bytes(std::process::id()).is_some_and(|bytes| bytes > 0));
    } else {
        assert_eq!(process_rss_bytes(std::process::id()), None);
    }
}
