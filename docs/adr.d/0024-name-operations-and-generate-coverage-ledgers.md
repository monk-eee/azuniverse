# ADR-0024: Name every operation, refuse unsupported ones by name, and generate coverage ledgers

- **Status:** Accepted

## Context

Each `az*` product keeps its own record of which Azure operations it supports.
Azcipher's [contract page](https://github.com/monk-eee/azcipher/blob/main/docs/compatibility/azure-contracts.md)
states totals such as "53 of 55 recognized operations implemented", and
Azuifer's README and compatibility guides list supported operations by hand.
These figures are typed by people. Nothing ties a row to the route that
serves the operation or to a test that sends it, so a row can claim support
after the route or the test is gone.

Products also answer requests they don't handle in different ways. The
engineering rules forbid turning an unsupported operation into a success, but
each product writes its own fallback, and nothing shared checks that the
fallback names what was asked for or that it can't return 2xx.

Azure Double, a public MIT-licensed Azure emulator, solved both problems with
one rule ([P3: Support only proven behavior](https://github.com/Azure/double/blob/main/docs/design/principles.md#p3-support-only-proven-behavior)):
every route carries the REST specification's `operationId`, an unsupported
operation fails with an error that names it, and `cargo xtask coverage`
generates each service's operations table from the pinned specification,
the route declarations and `// covers: <service> <operation>` comments before
HTTP tests. This record takes those ideas, not that code.

## Decision and scope

**Operation identity and refusal (`azuniverse-runtime`).** The runtime gains
`OperationId` (service, stable operation ID, optional specification reference)
and `check_operation_ids`, which rejects empty, non-ASCII-name or duplicate
IDs in a product's table. `Unsupported` is the outcome for a recognized but
unimplemented operation or for a request no route matched. It names the
operation (`GetSecret`, or `METHOD /path` with the query left out because it
can carry signatures, bounded to 256 characters). Its status is an
`UnsupportedStatus`, which only holds a 4xx or 5xx code and defaults to 501.
`Unsupported::respond` sets that status itself; the product supplies only the
body, its content type and extra headers through the `ErrorEnvelope` trait
(any `Fn(&Unsupported) -> ErrorBody` closure). The platform writes no Azure
error body. `UnmatchedFallback` turns an unmatched request into that reply;
with the `axum` feature, `UnmatchedFallback::apply` installs it as both the
router fallback and the wrong-method fallback and drains the request body
with `discard_body`.

The runtime is the right home because products already depend on it at run
time for their listeners, admin routes and `discard_body`, and the refusal is
served in production code. `azuniverse-testkit` is a dev-dependency for most
products, so a type there could not be used by product routes.

**Ledger generator (`azuniverse-testkit`).** The testkit gains a `ledger`
module. Its inputs are a pinned JSON list of one service's operations (with an
optional source, revision and API version), the product's own `OperationId`
table passed as `(service, operation)` pairs, and `// covers: <service>
<operation>` markers in test sources. Reading the same table the routes use
means there is no second list of implemented operations to keep in step.
Each pinned operation is
`covered` (registered and marked), `uncovered` (registered, no marker) or
`unsupported` (not registered). The ledger is deterministic Markdown or JSON,
ordered by operation ID, with counts and denominators. Building it fails,
naming the culprit, when the table repeats an operation, lists another
service's operation or an unpinned one, a marker names an operation the table
doesn't have, or a marker doesn't sit directly before a test function, or
marks a test that `#[ignore]` or `#[cfg_attr(…, ignore)]` skips.
`Ledger::sync` compares the ledger with the checked-in files and returns the
stale ones; with `LedgerSync::Update` it also rewrites them, so a product
test that asserts nothing was stale fails once, leaves the new ledger for
review, and fails CI whenever a change leaves the ledger behind.

The testkit is the right home because it already holds the scoped
conformance table and the ledger is test-time tooling. The ledger is written
in Rust because the repository's Python tooling audits repository files, and
products need to run the generator from their own Rust tests, where the
operation table is a value rather than a file.

**Unchanged.** The platform still knows no service semantics: service and
operation names are opaque strings supplied by products. The existing
`ConformanceTable` and its `exact` rules are unchanged; a covered ledger row
says a marked test exists, not that the behaviour matches Azure. No product
repository changes in this record; adoption follows below.

## Alternatives and consequences

- **Keep hand-written ledgers.** Costs nothing now but keeps rows that nobody
  can check. Rejected: the denominators are the claim users read first.
- **Scan product source for route declarations, as Azure Double does.** Needs
  a Rust tokenizer and per-product conventions for routing. Rejected for now:
  a product passes its operation table as a value instead, which works with
  any router.
- **A command-line generator reading a JSON list of registered operations.**
  Rejected: that list would repeat the product's `OperationId` table and could
  drift from it.
- **Return an Azure error body from the platform.** Each service's envelope
  differs (JSON `error.code`, XML `<Error>`, OData). Rejected: it would put
  service semantics in the platform.
- **Let products pick any status.** Rejected: the point is that an unmatched
  request can never succeed. Products still choose among 4xx and 5xx codes.
- **Python generator.** The repository has stdlib Python audits, but products
  would need to export their operation table to a file anyway. Rust lets them
  build the ledger from a test.

Consequences: markers are comments, so a reviewer, not the tool, checks that a
marked test really sends the operation over HTTP. A marker must sit directly
above the test's attributes; a blank line between them is an error. Pinned
lists are per service and per product; keeping them current with the REST
specification is a product task.

## Verification criteria

- `crates/azuniverse-runtime/tests/unsupported.rs` sends 3,600 deterministic
  method and path combinations to an `axum` router with one route and the
  fallback. Every request other than `GET`/`HEAD /known` gets 501; for
  non-`HEAD` requests the body names `METHOD /path` without the query. It
  fails if the fallback is removed (`axum` answers 404 and 405 without the
  name) or if an unmatched request succeeds.
- `unsupported_tests.rs` checks that `UnsupportedStatus::new` accepts exactly
  400 to 599 among 100 to 999, that an envelope can't change the status,
  that the path is bounded to 256 characters including the truncation
  marker and never repeats the query, and that duplicate or malformed
  operation IDs fail.
- `crates/azuniverse-testkit/tests/ledger.rs` builds the fixture ledger and
  checks each state and count, that input order doesn't change the output,
  that a repeated, unpinned or other-service table entry, an unregistered
  marker, an ignored test or a marker without a test fails with the file and
  line, that the checked-in fixture ledgers are current, and that
  `Ledger::sync` reports a stale or missing file without changing it in
  `Check` mode, rewrites it in `Update` mode, and accepts CRLF line endings.
  The tests also check that comments in literals or block comments do not
  count, oversized sources fail, and a structured pin cannot repeat an ID.
- Adoption is verified per product: once a product switches, its hand-written
  totals disappear and its CI runs the ledger check.

## Rollout and rollback

Ships in the next platform release as additive API. Products adopt it when
they move to that exact pin: declare an `OperationId` table, call
`check_operation_ids` from a test, refuse unimplemented operations through
`Unsupported`, apply `UnmatchedFallback`, pin each service's operations, add
`// covers:` markers, and replace hand-written totals with the generated
ledger checked in CI. See the
[adoption guide](../specs/azuniverse.md#operation-ids-and-coverage-ledgers).
Rollback removes the module and the guide; no persisted data or
wire behaviour of an existing product depends on them.
