# azuniverse-faults

Deterministic fault selection for opted-in local tests. Rules are bounded and
can expire after a configured number of matches. Seeded probabilities and
resumable snapshots let hosts reproduce rule selection.

The host owns opt-in, loopback restrictions, request exclusions, and applying
the selected action. This crate does not sleep or touch connections.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
