use std::{fmt::Write as _, num::NonZeroU32};

use serde::Serialize;

use crate::{Latencies, RunReport};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Resources {
    pub startup_ns: Option<u64>,
    pub rss_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Criterion {
    /// Two-sided relative change; 500 basis points means +/-5%.
    WithinBasisPoints(u16),
    /// Candidate must complete at least this multiple of the baseline rate.
    MinimumThroughputRatio(NonZeroU32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
    NotMeasured,
    ReportOnly,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricResult {
    pub metric: &'static str,
    pub baseline: Option<f64>,
    pub candidate: Option<f64>,
    pub ratio: Option<f64>,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComparisonReport {
    criterion: Criterion,
    same_concurrency: bool,
    error_free: bool,
    passed: bool,
    metrics: Vec<MetricResult>,
}

impl ComparisonReport {
    /// Callers must ensure equivalent workloads, hardware and measurement settings.
    /// Both runs must have the same concurrency, successful samples, and no workload
    /// errors. A duration budget ending in-flight operations is not a workload error.
    /// Optional metrics absent on both sides do not count as evidence for those metrics.
    pub fn compare(
        baseline: &RunReport,
        baseline_resources: Resources,
        candidate: &RunReport,
        candidate_resources: Resources,
        criterion: Criterion,
    ) -> Self {
        let throughput = |report: &RunReport| {
            (report.elapsed_ns > 0 && report.succeeded > 0)
                .then_some((report.succeeded as u64 * 1_000_000_000, report.elapsed_ns))
        };
        let metrics = vec![
            metric(
                "Throughput (ops/s)",
                throughput(baseline),
                throughput(candidate),
                criterion,
                true,
            ),
            latency(
                "p50 (ns)",
                baseline.latencies,
                candidate.latencies,
                |x| x.p50_ns,
                criterion,
            ),
            latency(
                "p95 (ns)",
                baseline.latencies,
                candidate.latencies,
                |x| x.p95_ns,
                criterion,
            ),
            latency(
                "p99 (ns)",
                baseline.latencies,
                candidate.latencies,
                |x| x.p99_ns,
                criterion,
            ),
            metric(
                "Startup (ns)",
                whole(baseline_resources.startup_ns),
                whole(candidate_resources.startup_ns),
                criterion,
                false,
            ),
            metric(
                "RSS (bytes)",
                whole(baseline_resources.rss_bytes),
                whole(candidate_resources.rss_bytes),
                criterion,
                false,
            ),
        ];
        let same_concurrency = baseline.concurrency == candidate.concurrency;
        let error_free = [baseline, candidate]
            .iter()
            .all(|run| run.warmup_errors() == 0 && run.workload_errors() == 0);
        let passed = same_concurrency
            && error_free
            && metrics[0].verdict == Verdict::Pass
            && metrics.iter().all(|metric| metric.verdict != Verdict::Fail);
        Self {
            criterion,
            same_concurrency,
            error_free,
            passed,
            metrics,
        }
    }

    pub fn passed(&self) -> bool {
        self.passed
    }

    pub fn metrics(&self) -> &[MetricResult] {
        &self.metrics
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn to_markdown(&self) -> String {
        let gate = match self.criterion {
            Criterion::WithinBasisPoints(points) => {
                format!("within +/-{:.2}%", f64::from(points) / 100.0)
            }
            Criterion::MinimumThroughputRatio(ratio) => {
                format!("throughput at least {ratio}x baseline")
            }
        };
        let decision = if self.passed { "PASS" } else { "FAIL" };
        let mut table = format!(
            "**{decision}** ({gate}; same concurrency: {}; no workload errors: {})\n\n\
             | Metric | Baseline | Candidate | Ratio | Result |\n\
             | --- | ---: | ---: | ---: | --- |\n",
            self.same_concurrency, self.error_free
        );
        for row in &self.metrics {
            let num = |value: Option<f64>| {
                value.map_or_else(|| "-".to_owned(), |value| format!("{value:.3}"))
            };
            let verdict = match row.verdict {
                Verdict::Pass => "pass",
                Verdict::Fail => "fail",
                Verdict::NotMeasured => "not measured",
                Verdict::ReportOnly => "report only",
            };
            let _ = writeln!(
                table,
                "| {} | {} | {} | {} | {verdict} |",
                row.metric,
                num(row.baseline),
                num(row.candidate),
                num(row.ratio),
            );
        }
        table
    }
}

fn latency(
    name: &'static str,
    baseline: Option<Latencies>,
    candidate: Option<Latencies>,
    field: fn(Latencies) -> u64,
    criterion: Criterion,
) -> MetricResult {
    metric(
        name,
        whole(baseline.map(field)),
        whole(candidate.map(field)),
        criterion,
        false,
    )
}

fn whole(value: Option<u64>) -> Option<(u64, u64)> {
    value.map(|value| (value, 1))
}

fn metric(
    name: &'static str,
    baseline: Option<(u64, u64)>,
    candidate: Option<(u64, u64)>,
    criterion: Criterion,
    throughput: bool,
) -> MetricResult {
    let value = |(numerator, denominator): (u64, u64)| numerator as f64 / denominator as f64;
    let mut row = MetricResult {
        metric: name,
        baseline: baseline.map(value),
        candidate: candidate.map(value),
        ratio: None,
        verdict: Verdict::NotMeasured,
    };
    match (baseline, candidate) {
        (Some((a, a_den)), Some((b, b_den))) => {
            // Cross multiply exact counts/times. Throughput numerators are at most
            // MAX_OPERATIONS * 10^9, so the products including thresholds fit u128.
            let before = u128::from(a) * u128::from(b_den);
            let after = u128::from(b) * u128::from(a_den);
            row.ratio = (before > 0).then_some(after as f64 / before as f64);
            let passes = match criterion {
                Criterion::WithinBasisPoints(points) => {
                    before.abs_diff(after) * 10_000 <= before * u128::from(points)
                }
                Criterion::MinimumThroughputRatio(ratio) if throughput => {
                    after >= before * u128::from(ratio.get())
                }
                Criterion::MinimumThroughputRatio(_) => {
                    row.verdict = Verdict::ReportOnly;
                    return row;
                }
            };
            row.verdict = if passes { Verdict::Pass } else { Verdict::Fail };
        }
        (None, None) => {}
        _ if !throughput && matches!(criterion, Criterion::MinimumThroughputRatio(_)) => {}
        _ => row.verdict = Verdict::Fail,
    }
    row
}
