# azuniverse-events

Shared event envelopes and opt-in outbound delivery. The host chooses the
event IDs, timestamps, data, and a trusted endpoint. This crate does not
implement Azure routing, subscription validation, batching, or product events.
It serializes one Event Grid event as a JSON array, or one structured
CloudEvents 1.0 event as a JSON object. The types model JSON envelopes; callers
remain responsible for valid timestamps, URI references, and event semantics.

The HTTP publisher requires an explicit endpoint. Use HTTPS for remote
receivers; plain HTTP is allowed only for numeric loopback addresses.
The host must validate destinations if they are not trusted configuration.
The client does not follow redirects or read response bodies. It bounds
encoded payloads (up to 1 MiB), simultaneous publishes (16 per instance),
attempts, backoff, and total delivery time. Retries are disabled by default.
When enabled, a retry can duplicate an accepted event, so receivers should use
stable event IDs to deduplicate. A cancelled publish is not a delivery receipt.

Configure an existing, dedicated, host-owned directory for dead letters.
Use the same capacity for concurrent writers and keep the directory and its
ancestors protected from unrelated writers. Numbered records contain only
the schema, failure classification, optional numeric HTTP status, and injected
failure time. No event fields, endpoint text or response data are written.
These records support diagnosis, not automatic replay. A full store returns
an error without evicting records; stop writers before clearing processed
records. The directory also holds a lock file and at most one staging file.

See [ADR-0009](../../docs/adr.d/0009-events-crate.md) for scope and verification.
