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
payload from 161,047 to 163,921 bytes. A byte count tells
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
against `2f1f8c5` in Chromium 158.0.8127.18. Each navigation used a new
context with caching off. Time ends at the frame after the Fleet cards and
enabled Refresh control appear. The test also opens Trace Stream by keyboard.

| Profile | Previous median (range), ms | With picker median (range), ms | System CPU |
| --- | ---: | ---: | ---: |
| Loopback | 1,031 (734–3,160) | 887 (564–1,795) | 100% |
| Loopback, 4× CPU slowdown | 5,355 (3,463–7,734) | 5,244 (4,456–8,141) | 97% |
| Simulated 1 Mbit/s down, 0.5 up, 150 ms latency | 2,598 (2,398–3,228) | 2,643 (2,535–4,000) | 98% |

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
