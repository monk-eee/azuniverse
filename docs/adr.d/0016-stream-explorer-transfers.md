# ADR-0016: Stream explorer transfers, page previews and measure Workbench startup

- **Status:** Accepted
- **Decision:** On 2026-12-22, we chose streamed transfers, paged previews and measured Workbench startup instead of fixed transfer and asset size limits.

## Problem

[ADR-0012](0012-modern-lightweight-azuniverse-ui.md) limits interactive
previews to 1 MiB. Enforcing that limit in the proxy also rejects a
download that the browser could write straight to disk. Raising the limit
would still require memory proportional to each transfer.

The same decision caps the embedded UI at 150 KiB. Adding repository
search, paging and keyboard fixes to the streaming host increased the
payload from 158,819 to 161,693 bytes. A byte count tells
us what changed, not when someone can start using the page.

## Decision

Replace the 1 MiB preview rule. Stream uploads and downloads with
backpressure and stop idle connections rather than long transfers.
Keep small control messages bounded. Show one page or byte range at a
time and offer **Load more** or **Download**. Render only the visible
portion of large histories and diffs.

Keep the existing loopback, TLS, header, mutation and redirect checks.
Replace ADR-0012's fixed asset-size limits, including their restatement
in [ADR-0013](0013-live-storage-explorer-and-queue-visibility.md), with
per-file size and growth reports and a cold-start comparison in Chromium.
Keep the UI framework-free, embedded verbatim without a frontend build,
with no external requests. A larger fixed number would postpone the same
decision without measuring the effect on users.

## Startup evidence

Seven alternating pairs per profile compared local Windows debug builds
against `16d90d7` in Chromium 151.0.7922.34. Each navigation used a new
context with caching off. Time ends at the frame after the Fleet cards and
enabled Refresh control appear. The test also opens Trace Stream by keyboard.

| Profile | Previous median (range), ms | With picker median (range), ms | System CPU |
| --- | ---: | ---: | ---: |
| Loopback | 678 (361–985) | 651 (400–1,412) | 99% |
| Loopback, 4× CPU slowdown | 4,434 (2,937–9,732) | 4,061 (2,161–7,920) | 95% |
| Simulated 1 Mbit/s down, 0.5 up, 150 ms latency | 2,808 (2,554–3,232) | 2,709 (2,518–3,404) | 98% |

These are diagnostics from a busy machine, not evidence of a speedup or
of zero cost. The ranges overlap in all three profiles.
The old limit would have rejected the change in every profile. Review
[startup and asset reports](../../crates/azuniverse-ui/README.md#workbench-checks)
for UI changes. Investigate a repeatable slowdown against the same baseline
and conditions before shipping, particularly on constrained links.

## Consequences and verification

Once headers have gone out, an interrupted response must fail the stream,
not return a new status. Test cancellation and stalled connections. Compare
a direct and proxied 1 GiB transfer, checking byte counts, throughput and
resident memory throughout. In Chromium, reach the end of a 200,000-line
diff and a 50,000-commit history without rendering every row. Repeat the
proxy security tests. Roll back to the previous host if these checks fail.
