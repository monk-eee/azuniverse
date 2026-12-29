# azuniverse-runtime

Shared process plumbing for local emulators: CLI flags, loopback bind safety,
an admin HTTP listener, health and readiness reporting, structured logging,
and graceful shutdown. The Oxidizer runtime bootstrap uses `arty` and
`anyspawn`. Products supply their own routes and service behavior.

## Who can call the admin listener

`Admin` answers requests addressed to `localhost`, `127.0.0.1` or `[::1]`, on
any port, and refuses requests that another website sends. If the listener
isn't bound to loopback, it also answers IP addresses, single-label names such
as Compose services, and private suffixes. `/healthz` and `/readyz` answer any
name, for container probes. Invalid hosts or origins get 403. The two probes
need no token; all other admin routes (including `/status`) need a bearer
credential. Missing or invalid credentials get a 401 bearer challenge.

The admin address follows the data listener on loopback. With a non-loopback
data bind, it defaults to `127.0.0.1`; use `--admin-bind same` or
`<PRODUCT>_ADMIN_BIND=same` to match data, never to bind more widely. Use
`RuntimeConfig::require_admin_bind_choice` when a product option requires an
explicit decision and `RuntimeConfig::log_admin_address` after binding.

Set `RuntimeDefaults::product` and resolve the shared flags before starting.
`load_admin_token` reads `--admin-token-file`, `<PRODUCT>_ADMIN_TOKEN_FILE`,
or `<PRODUCT>_ADMIN_TOKEN`; otherwise it creates a private `admin-token`
under the data location (a private temporary file for an in-memory instance).
Call it before starting the async runtime or on a blocking worker.
Use `config.admin_client()` in admin CLIs. Readiness-only callers can send
an unauthenticated `GET /readyz`.

To let operators add names, flatten the shared flag and pass it on:

```rust,ignore
#[derive(clap::Args)]
struct Serve {
    #[command(flatten)]
    access: azuniverse_runtime::AdminAccessArgs, // --allow-admin-host NAME
}

let names = std::env::var("MYPRODUCT_ALLOW_ADMIN_HOST").ok();
let auth = config.load_admin_token()?;
let admin = Admin::new("myproduct", "1.0.0", auth)
    .with_access(serve.access.resolve(names.as_deref())?);
```

`serve_admin` fits the policy to the bound address. Add routes with
`Admin::with_routes`: routes added to the router that `into_router` returns are
not checked. If you call `into_router` yourself, use
`AdminAccess::for_listener`. Servers that don't use `axum` call
`AdminAccess::check` first, then `AdminAuth::check` before routing. Retain the
challenge from `AdminUnauthorized::into_response`. Never log the token or
raw Authorization headers. Include the token in the configured trace redactor.

Before you refuse a request yourself, pass its body to `discard_body`. Otherwise
a caller on Windows can get a dropped connection instead of your reply.

Data listeners need more names. `DataHosts::check` accepts IP addresses,
single-label and private names, plus the names a product adds, and leaves the
error format to the product. Nothing applies it for you.

`PageOrigin::of` says whether a request has no `Origin`, comes from a page at
the same address, or comes from another one, so a product can apply its own
rule. To trust another page, compare its exact `WebOrigin` with the ones the user
listed. Don't reuse the listener's `DataHosts` for that: it accepts every private
name, and may hold Azure suffixes where anyone can publish a page. If you must
match by name, use `is_added` on a separate `DataHosts` that holds only the names
the user trusts as web pages.

## Test clock

`TestClockRoutes` answers `GET /clock` and `POST /clock/set?at=`,
`/clock/advance?by=`, `/clock/freeze` and `/clock/resume`, as
[ADR-0020](../../docs/adr.d/0020-share-one-set-of-test-clock-routes.md) describes:

```rust,ignore
let access = serve.access.resolve(names.as_deref())?;
let clock_routes = TestClockRoutes::new(config.test_clock, test_clock, access.clone(), auth.clone());
let admin = Admin::new("myproduct", "1.0.0", auth)
    .with_access(access)
    .with_routes(clock_routes.into_router());
```

It refuses other websites, and answers 404 unless the user passed `--test-clock`.
Pass the setting even if your product always has a clock internally, and test
that all five paths answer 404 without the flag.

Servers without `axum`, and products with their own handler for one of the paths,
call `answer(method, uri, headers)`. It returns `None` for other paths.

## Unsupported operations

Give each operation your routes answer an `OperationId` with the REST
specification's `operationId`, and check the table with `check_operation_ids`
in a test. Refuse what you don't do with a reply that names it and can't
succeed ([ADR-0024](../../docs/adr.d/0024-name-operations-and-generate-coverage-ledgers.md)):

```rust,ignore
const PURGE: OperationId = OperationId::new("key-vault", "PurgeDeletedSecret");
let envelope = |refusal: &Unsupported| ErrorBody::new("application/json", my_error_json(refusal.message()));
let reply = Unsupported::operation(PURGE).respond(&envelope); // 501, names PurgeDeletedSecret
let router = UnmatchedFallback::new("key-vault", envelope).apply(router); // after the last route
```

The status is always 4xx or 5xx; `with_status` picks one other than 501. The
envelope sets only the body, its content type and extra headers. An unmatched
request is named `METHOD /path`, without its query.

## HTTPS listeners

With the `tls` feature, `TlsListener::new(tcp, acceptor)` terminates TLS for
`serve_arty`. Each handshake runs in its own task, so a client that connects and
sends nothing doesn't hold up others. A handshake may take 10 seconds, and at
most 128 run at once. When that many are waiting, the oldest is dropped after its
first second to let a new client in. A server with its own accept loop calls
`next()`; it doesn't need the `axum` feature. Dropping a connection tells the
client that it ended, so a closed WebSocket doesn't look cut off.

## Logs that nobody reads

`init_logging` never waits for whoever reads the log. A thread of its own writes
the lines, up to 20 ms later; errors are written at once. When a pipe is full
or a disk is slow, up to 1 MiB of lines wait, and another 256 KiB of errors.
Lines that don't fit are dropped, and a notice in the log says how many and
how many of them were errors. When the log goes to standard error, panics go
through it too, and the panicking thread waits up to a second for its message.

When a log file can't be written, for example because the disk is full, those
lines are counted too. Standard error says so once, and once more when writing
works again.

`boot::block_on` and `boot::block_on_with` wait up to a second for the last
lines and report a timeout. If your process ends any other way, such as with
`std::process::exit`, call `drain_log` first and handle its result. A timeout
means the writer still has pending output; any warning sent to a blocked
stderr can be read only if stderr starts making progress before exit. Use
`print_error` instead of `eprintln!` to say why the process ends, because
`eprintln!` can wait for ever.

Products that don't use `tracing` can use `LogWriter` directly, or
`LogWriter::start_file` for a log file:

```rust,ignore
let mut log = LogWriter::start(std::io::stderr(), |dropped| format!("{dropped}\n"))?;
log.catch_panics(); // optional: replaces the process's panic hook
log.write_all(b"started\n")?;
log.for_errors().write_all(b"could not save\n")?;
log.drain()?; // propagate a timeout to the caller
```

## Panics in a single request

A panic in any task stops the process. That is right for an accept loop or a
background job, but it also means that one faulty request ends everyone's work.
To survive those, wrap single requests and connections:

```rust,ignore
// After init_logging.
let guard = PanicGuard::new(|panic| tracing::error!("{panic}"));
health.register(Arc::new(guard.clone())); // degraded after the first panic
serve_arty_guarded(listener, router, shutdown, guard).await;
```

For the admin listener, pass a clone to `serve_admin_guarded`. Both listeners then
share one count.

Call `set_request_id` once a request has its ID, so the log line can be matched
with what the client saw. `azuniverse-store` takes the request along to its own
threads. For other threads of your own, use `carry_request`. With a connection loop of your own, call
`guard.run(connection)`. Tasks that a request spawns need their own `run`.

Only opt in once later requests don't depend on what a panicking one leaves
behind: no poisoned lock, no half-done change, no clean-up after an `await` or
that undoes a finished commit, and no child process that goes on.
[ADR-0019](../../docs/adr.d/0019-survive-panics-in-single-requests.md) has the list.

## Blocking work

Database calls and file access go through `exec::spawn_blocking`. Short jobs share
a warm thread. As soon as one takes longer than about 0.25 ms, another thread takes
over the others, so a slow job holds up no other. The limit is 512 threads;
`BootOptions::with_blocking_threads` changes it.

On Windows, files that are flushed at the same time slow each other down a lot. If
your product calls `sync_all` from several requests, let them take turns there,
together with its SQLite commits. On Linux, overlapping flushes are faster.

## Private files

Other users of the computer must not open keys and databases, or put their own files
in place of yours. On Windows, a file gets the permissions of its folder; on Unix,
those of the umask. At every start:

1. `prepare_data_dir(folder)` creates the data folder, or warns if others can change
   an existing one. Use `create_private_temp_dir(prefix)` for temporary folders.
2. `write_private_file(path, bytes)` for a key or token, and
   `keep_private_or_warn(path)` for one that exists already.
3. `write_public_file(path, bytes)` for a certificate that others may read.
4. `keep_database_private(path)?` before SQLite opens a database, under your lock. If
   it returns `true`, the database is new: let SQLite switch to WAL, close it, and call
   it again. `azuniverse-store` does this and step 1.

On Windows these run `icacls`, about 50 ms each time, so don't call them for every
request or blob. Protect a folder of your own with `keep_private_or_warn(folder)`
instead: what's inside inherits it. Call all of them off the async threads. See
[ADR-0021](https://github.com/monk-eee/azuniverse/blob/main/docs/adr.d/0021-keep-keys-and-databases-private.md).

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
