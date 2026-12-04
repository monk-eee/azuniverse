# azuniverse-store

Guarded SQLite storage with ordered migrations, an exclusive file lock, a
dedicated writer thread, and pooled readers. Disk-backed stores use WAL;
in-memory stores do not. Products supply their own schema and queries.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
