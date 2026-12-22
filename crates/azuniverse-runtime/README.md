# azuniverse-runtime

Shared process plumbing for local emulators: CLI flags, loopback bind safety,
an admin HTTP listener, health and readiness reporting, structured logging,
and graceful shutdown. The Oxidizer runtime bootstrap uses `arty` and
`anyspawn`. Products supply their own routes and service behavior.

## CPU affinity on Linux

An `arty` async worker can be pinned to one CPU. `exec::spawn_balanced`
spreads tasks across workers, but each task still sees its worker's mask.
Use `exec::startup_parallelism()` to size shared work. It returns the
launching thread's estimate before `boot::block_on` or `boot::block_on_with`
started the runtime, not a live reading. It returns `None` outside a booted
runtime, with `exec::install_arty` alone or when the OS estimate failed.

New threads and child processes inherit the launching thread's mask. Under
`boot`, put the actual `command.spawn()` or thread creation inside
`exec::spawn_blocking`. Building the command there but starting it back on
the async worker won't help. Keep ownership, cancellation and supervision
with the caller. This respects the caller's CPU allocation; it cannot undo
a restriction inherited before startup.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
