# ADR-0016: Stream explorer transfers and page previews

- **Status:** Proposed

## Problem

[ADR-0012](0012-modern-lightweight-azuniverse-ui.md) limits interactive
previews to 1 MiB. Enforcing that limit in the proxy also rejects a
download that the browser could write straight to disk. Raising the limit
would still require memory proportional to each transfer.

## Proposal

Replace only the 1 MiB preview rule. Stream uploads and downloads with
backpressure and stop idle connections rather than long transfers.
Keep small control messages bounded. Show one page or byte range at a
time and offer **Load more** or **Download**. Render only the visible
portion of large histories and diffs.

Keep the existing loopback, TLS, header, mutation and redirect checks.
The 150 KiB page weight budget is unchanged.

## Consequences and verification

Once headers have gone out, an interrupted response must fail the stream,
not return a new status. Test cancellation and stalled connections. Compare
a direct and proxied 1 GiB transfer, checking byte counts, throughput and
resident memory throughout. In Chromium, reach the end of a 200,000-line
diff and a 50,000-commit history without rendering every row. Repeat the
proxy security tests. Roll back to the previous host if these checks fail.
