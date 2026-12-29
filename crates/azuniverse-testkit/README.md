# azuniverse-testkit

Helpers for sanitized request cassettes, structural replay comparisons, and
scoped conformance evidence. Products supply the scenarios and comparison
rules. Using the library does not establish Azure compatibility.

The `ledger` module builds an operation coverage ledger from a pinned
operation list, the product's own `OperationId` table, and `// covers:
<service> <operation>` markers above tests
([ADR-0024](../../docs/adr.d/0024-name-operations-and-generate-coverage-ledgers.md)).
A product test calls `Ledger::sync`, which reports and, with
`LedgerSync::Update`, rewrites a stale checked-in ledger. A covered operation
has a marked test; that is not evidence that it matches Azure.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
