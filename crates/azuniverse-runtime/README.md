# azuniverse-runtime

Shared process plumbing for local emulators: CLI flags, loopback bind safety,
an admin HTTP listener, health and readiness reporting, structured logging,
and graceful shutdown. The Oxidizer runtime bootstrap uses `arty` and
`anyspawn`. Products supply their own routes and service behavior.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
