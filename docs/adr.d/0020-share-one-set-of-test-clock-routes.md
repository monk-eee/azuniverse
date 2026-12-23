# ADR-0020: Share one set of test clock routes

- **Status:** Proposed

## Context

`azuniverse serve --test-clock` forwards each clock change to the registered
products, so that expiry can be tested across services at once. Every product
wrote its own clock routes, and they don't match what the host sends. A
[run with all products](https://github.com/monk-eee/azuniverse/actions/runs/51416482451)
released on 2026-12-24 gave:

| Product | freeze, resume | advance | set |
| --- | --- | --- | --- |
| Azguard 0.3.0 | yes | yes | no: expects `to=` instead of `at=` |
| Azcrate 0.1.4 | yes | no: expects a JSON body | no route |
| Azuifer 0.5.3 | no: has its own paths, `/_azuifer/clock` | no | no |
| Azcipher 0.2.4, Azbus 0.1.5 | no routes | no | no |

Azforge has no test clock.

## Decision and scope

### Wire contract

These routes are on the admin listener and exist only with `--test-clock`.

| Request | Effect |
| --- | --- |
| `GET /clock` | Shows the clock |
| `POST /clock/set?at=<RFC 3339>` | Moves to that instant, forwards or back. A frozen clock stays frozen, a running one keeps running |
| `POST /clock/advance?by=<ISO 8601 duration>` | Moves forward, for example `PT1H` or `P1D`. No signs, weeks, months or years |
| `POST /clock/freeze` | Stops the clock. Does nothing if it is stopped |
| `POST /clock/resume` | Continues from the time shown. Does nothing if it is running |

- **Answer:** `200` and JSON for all five, with the state after the change:

  ```json
  {"unix_ms": 1924992000000, "time": "2031-01-01T00:00:00.000Z", "frozen": true, "offset_ms": 126937854574}
  ```

  `offset_ms` is the difference from the clock's own base. A product may add
  fields. The host only reads the status.
- **Bad request:** a missing, repeated or invalid `at` or `by` gives `400` and
  `{"error": "..."}`. The clock doesn't change.
- **No `--test-clock`:** `404` for all five.
- **Request body:** ignored. The host sends `{}` with
  `Content-Type: application/json` and `x-azuniverse-ui: 1`. A product may
  require either of these for its admin changes, but nothing else.
- **Access:** the same `Host` and `Origin` rules as every other admin route
  ([ADR-0017](0017-check-host-and-origin-on-admin-listeners.md)), and the
  product's own rules for admin changes. The host forwards only to `http://`
  addresses on loopback.

The host wraps the state in its own answer, because it also lists the products:
`{"clock": {...}, "products": [{"service": "azguard", "status": 200}]}`. That
doesn't change.

### Moving back

`advance` only moves forward. To go back, use `set` with an earlier time. The
Workbench's **-1h** button sends `advance?by=-PT1H` today, which always fails with
`400`. It will read `GET /clock` and call `set` with the time one hour earlier. The
clock stays frozen or running, and products that follow `set` move with it.

Going back doesn't undo what a product already did, such as deleting expired data.
A token issued at a later time isn't valid yet.

### Where the code lives

- `azuniverse-clock` gets the parsing, the change and the state as JSON text. It
  takes the path and the decoded `at` or `by` as text and has no HTTP types and no
  new dependencies. A product with its own admin server calls it directly, as it
  does with `AdminAccess::check`.
- `azuniverse-runtime` gets a function behind the `axum` feature that returns the
  five routes for a `TestClock`. A product passes them to `Admin::with_routes`,
  so the access rules apply.
- The host uses the same code for its own clock.

### What changes for each product

Existing paths and parameters keep working. Each product decides when to adopt.

| Product | Keeps | Changes |
| --- | --- | --- |
| Azguard | `set?to=`, `clock_unix_ms` in answers | Adds `at=`, `GET /clock` and the shared fields |
| Azcrate | `advance` with `{"seconds": N}` when `by` is missing | Adds `set` and `by=`. Freeze and resume answer `200` with the state instead of an empty `204` |
| Azuifer | `/_azuifer/clock` and its `advance` | Adds the shared routes for the same clock |
| Azcipher | `--test-clock` | Adds the routes. Its README says there is no such endpoint, so that is Azcipher's decision |
| Azbus | `--test-clock` | Adds the routes by hand first, to this contract |

### Not included

- A product that registers later doesn't get the host's current time.
- A change that some products refuse isn't undone in the others. The host's answer
  shows each product's status.

## Alternatives and consequences

- **Teach the host each product's routes.** Rejected: the platform must not know
  about products, and every new product would need a host release.
- **Put the routes in `azuniverse-http`.** Rejected: that crate serves the data
  listeners. The admin listener and its access rules are in `azuniverse-runtime`.
- **Send the host's absolute time after every change.** This would correct small
  differences between running clocks, but it hides which call a product refused.
  It can be added later without changing the products.
- Accepting `at=` with other names in the shared code was rejected. Azguard's
  `to=` stays in Azguard.

The routes become a public contract: later versions can add fields and routes, but
not change these.

## Verification criteria

- Contract tests in `azuniverse-clock` for each request, exact boundaries, invalid
  and repeated parameters, and an unchanged clock after a refusal. They need no
  HTTP server and no waiting.
- Route tests in `azuniverse-runtime`: `404` without a clock, `405` for the wrong
  method, and `403` for a foreign `Host` or `Origin`, before the clock changes.
- The dependency list of `azuniverse-clock` doesn't change, and its public API names
  no HTTP type.
- One run starts the host and every product that adopted the routes. After `set`,
  `advance`, `freeze` and `resume`, each answers `200` and shows the same frozen
  time as the host. A real effect follows in at least two products, such as an
  expired token in Azguard and an expired message in Azbus. It joins the
  nightly docs test.
- In a browser, **-1h** moves a frozen and a running host clock back one hour, and the
  products that follow `set` show the same time.
- Each product's existing clock tests pass unchanged, except Azcrate's `204`.

## Rollout and rollback

1. Accept this record. Azbus can implement the contract by hand at once.
2. Add the shared code in the version after 0.3.8 and use it in the host.
3. Products adopt it in their own releases, and the README names each one once its
   release is out.

The routes only add to each product. To go back, a product pins its previous
Azuniverse version.
