# ADR-0009: Add service-independent event delivery

- **Status:** Accepted

## Context

The [platform specification](../specs/azuniverse.md#3-crates) calls for shared
event delivery before product integrations. There is no matching Azuifer
v0.4.0 implementation to extract. Azuniverse already has a ring-only outbound
client, but its bounded GET policy is not a POST delivery contract.

## Decision and scope

- Model the Event Grid JSON envelope and structured JSON CloudEvents 1.0.
  POST a single-element array for Event Grid and a single object for CloudEvents.
  Products own payloads, ID generation, timestamps and subscription semantics.
- Provide a publisher trait and a bounded HTTP adapter built on
  `azuniverse-http`. The host supplies a trusted endpoint (HTTPS, or numeric
  loopback HTTP). Do not follow redirects, use a proxy, or buffer response bodies.
  Use Seatbelt/Recoverable for deadlines and capped exponential backoff; retry
  only after opt-in. Time for retries and failure timestamps is injected.
- Keep bounded dead-letter metadata in a dedicated host-owned directory.
  Refuse symlinks, Windows reparse points, unexpected files and oversized
  records. Serialize cooperating writers with a filesystem lock. Sync a
  fixed staging file and rename it into a free numbered slot on the same
  filesystem. Never persist envelope text, request/response data or destination
  text. A full directory preserves existing records and returns an error.
  Portable path checks do not protect against a hostile concurrent directory
  owner; the host must protect the directory and its ancestors.

## Alternatives and consequences

- Reusing the GET policy directly would conflate idempotent reads with POST
  delivery. Reuse its transport instead. Retrying a POST can duplicate a
  delivery, and the sender cannot guarantee exactly-once behavior.
- Keeping the full envelope for replay would require reliable sanitization of
  arbitrary nested data and credential-bearing text. An allowlist of fixed
  metadata prevents that data from entering the filesystem, but these dead
  letters cannot replay events or identify them by caller-supplied ID.
- An unbounded append log or database adds either retention failures or a
  persistence dependency. Fixed slots bound disk usage and keep recovery
  simple, at the cost of scanning the configured directory on failures.

## Verification criteria

- With a loopback receiver, verify exact JSON fields and content types for both
  schemas, unchanged bodies on 429/5xx retries, and no retry for a permanent
  failure. Verify total timeout using a controlled clock.
- Verify that an exhausted delivery creates only the allowlisted record,
  timestamped by the injected clock. Reopen the store, fill its capacity,
  then verify the next failure does not overwrite existing records.
- Reject an event one byte over its configured limit before network I/O.
  Reject unsafe directory or record links and oversized on-disk records.
  Keep the lockfile on public crates.io and pass the existing ring-only
  dependency policy without changing it.

## Rollout and rollback

Add the library only; the roadmap's product integrations are separate.
No outbound traffic occurs without constructing and using a publisher.
Hosts can stop constructing publishers and retain or remove failure metadata
according to their local policy. No downstream parity or replay is claimed.
