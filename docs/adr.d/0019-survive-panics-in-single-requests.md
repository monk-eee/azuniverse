# ADR-0019: Let a product survive a panic in a single request

- **Status:** Accepted

## Context

All six products, the `azuniverse` host and Azredit's token checker run on
`arty`. What a panic does depends on where it happens:

- **In an async task**, such as a request, a connection, an accept loop or a
  background job, `arty` stops the runtime and the process exits. One faulty
  request ends everyone's work.
- **In blocking work**, such as a database call, `arty` returns a `JoinError` and
  carries on. The request fails, but a lock the work held can stay poisoned.

The second case can be worse. In Azuifer, before its own fix, a panic during a
database call left the server running while it refused every later request to
that store.

Surviving a panic isn't safe by itself. A process that exits also cleans up: the
next start removes unfinished files, releases locks and reads the last saved
state. Azforge has two places that rely on this. A push cleans up after Git once
an `await` returns, and saving tokens marks changes as unsaved again if writing
fails. After a panic neither happens.

## Decision and scope

**A panic stops the process unless the code around it says otherwise.** That
stays the default for every task, so anything nobody thought about stops loudly
instead of failing quietly.

`azuniverse-runtime` adds an opt-in `PanicGuard` for single requests and
connections:

- `PanicGuard::run` runs one future. After a panic it drops the future and returns
  `Panicked`.
- `serve_arty_guarded` uses it for each request, each answer's body and each
  connection. A request that panics gets a 500 if no answer has started.
  Otherwise the answer is cut off. Other requests and connections go on.
- `serve_admin_guarded` does the same for the admin listener. It takes a clone of the
  same guard, so both listeners share one count. The Host and Origin check stays
  part of the router and runs inside the guard.
- What is left of the work is dropped inside the guard too, also after a client has
  cancelled an HTTP/2 request. Clean-up can panic as well, for example on a lock
  that the first panic poisoned.
- Products with a connection loop of their own (Azbus, Azforge and Azcipher) call
  `run` around the connection, and around each request if they can answer 500.
- Blocking work that a guarded request starts through `exec::spawn_blocking` is
  reported the same way.

**Reporting.** The panic hook calls the product's `report` function at once, on the
panicking thread. It gets the source location, the request ID the product set
with `set_request_id`, and the message only if that is a fixed text. A message put
together at run time can contain a request's data, so it is left out. The
guard counts panics for a metric. As a health probe it turns degraded after the
first one, so `/status` shows it while `/readyz` stays ready.

`azuniverse-store` reads through a spawner, writes on a thread of its own, and
catches panics there. The request gets an error and the product goes on, as before
this record. The store takes the guarded request along with `carry_request`, so such
a panic is reported and counted like any other in that request. This makes the store
depend on `azuniverse-runtime`. A setting for each product, or a field in
`StoreOptions`, was rejected: products would forget the first, and the second breaks
code that lists every field. Without a guard, the ordinary panic hook gets these
panics.

**Still fatal:** an accept loop, a background job, a task that a request spawns
without a guard of its own, a second panic while the first one unwinds, a panic
that reaches C code, and builds with `panic = "abort"`. The log is written before
the process ends, for up to a second, as for any other fatal panic.

**Before a product opts in**, it checks that later requests don't depend on what a
panicking one leaves behind:

- No lock stays poisoned. Either the state is put right, or the process stops.
- Changes are complete or not there at all. A transaction does this; a sequence of
  assignments doesn't.
- Clean-up runs when a future is dropped, not after an `await`.
- Clean-up that undoes work is switched off as soon as the commit succeeds, before
  anything else that can panic or wait. Otherwise a panic right after the commit
  deletes content that the database already refers to. Azuifer had this bug.
- Child processes are stopped when the future is dropped, and what they leave
  behind is removed: Azforge's `git receive-pack` can leave a lock file on a
  branch.

No product changes with this record.

## Alternatives and consequences

- **Do nothing.** Simple and safe, but one faulty request stops everyone's work.
- **Tell `arty` to ignore panics** (`TaskPanic::ignore`). One line, but a panic in
  an accept loop would leave a process that looks healthy and accepts nothing.
  The hook can't tell which task panicked.
- **List the critical tasks instead**, and survive all others. A task that somebody
  forgets to list then fails quietly.
- **`tower-http`'s `CatchPanic`.** It covers the handler, but not the answer's body,
  connections without `axum` or blocking work, and adds a router layer.
- **Restart the process from outside.** Containers do this already. It loses
  in-memory data and breaks every open connection.

A product that opts in can keep running with state its authors didn't expect.
The guard makes that visible, but can't prevent it. A guarded request costs one
allocation for its ID, and its answer's body is wrapped once more. `serve_arty`
without a guard costs nothing extra.

## Verification criteria

- With a guard, a panic in a handler, halfway through an answer, in blocking work
  and in 16 requests at once fails only those requests. A connection that was
  open before still works, a new one is accepted, and shutdown ends normally.
- Over HTTP/2, clean-up that panics after a panic, or after the client cancelled,
  leaves the process and the connection working.
- When guarded work ends the process, the log says why, and nobody has to read it.
- The report has the location and the request ID, and doesn't have a message that
  was put together at run time.
- A connection loop that calls `run` goes on, and what the connection held is
  released.
- Without a guard, a panic in a request stops the process. So does one in a
  background task, even when a guarded request started it.
- Each product that opts in tests that its store, locks and clean-up work after a
  panic halfway through an operation.

## Acceptance

Accepted on 2026-12-31. The platform part shipped in 0.3.7 to 0.4.0, and its
criteria are covered by `azuniverse-runtime`'s `panics` and `fatal_panics` tests,
which run on every operating system in CI. The last criterion is per product and
stays open until each product that opts in adds its own after-panic store and
lock test.

## Rollout and rollback

This comes in 0.3.7, and `serve_admin_guarded` and `carry_request` in the version
after 0.3.8. Each product opts in with its own change and
its own evidence. To go back, a product calls `serve_arty` again.
