# azuniverse-store

Guarded SQLite storage with ordered migrations, an exclusive file lock, a
dedicated writer thread, and pooled readers. Disk-backed stores use WAL;
in-memory stores do not. Products supply their own schema and queries.

A panic in a read or write is an error for its caller, and the store keeps working.
A product that survives panics calls
`set_caller_scope(azuniverse_runtime::carry_request)` once at the start, so that
these are logged and counted with their request.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
