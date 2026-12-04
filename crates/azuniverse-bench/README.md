# Azuniverse benchmark harness

This standalone crate runs caller-supplied async workloads on Tokio. It does
not start servers, infer readiness, choose endpoints, or send network traffic
on its own. Use a multi-thread Tokio runtime when the benchmark requires OS
thread parallelism.

- Set `RunConfig::concurrency`, warmup iterations per worker, a global
  measured iteration cap, and a time budget. Warmup finishes before measurement;
  the two phases have independent deadlines. A warmup that misses its deadline
  stops the run, rather than producing a partial benchmark.
- Use `run` for exact nearest-rank p50/p95/p99, min/max in nanoseconds, and
  successful operations per measured second. Failed and cancelled operations
  are counted separately and excluded from latency samples. Workloads must
  yield, be safe to cancel, and not leave detached work.
- Use `measure_startup` with your launch-to-ready future and explicit timeout.
  The caller owns process cleanup even on timeout. `process_rss_bytes` samples
  current resident bytes for a single PID on Linux, macOS, or Windows; it does
  not measure lifetime peak or count child processes. An unavailable measurement
  is `None`.
- Use `ComparisonReport` for a two-sided tolerance (500 basis points is
  +/-5%) or a minimum throughput multiplier (4 is 4x). Reports are available
  as JSON or Markdown. Run on matched hardware and workload settings; a passing
  comparison isn't evidence of product parity. Optional metrics missing from
  both runs aren't evaluated.
