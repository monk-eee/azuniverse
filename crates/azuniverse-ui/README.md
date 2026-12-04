# Azuniverse UI

The optional admin web UI from section 7 of the
[platform specification](../../docs/specs/azuniverse.md). It's static HTML, CSS
and JavaScript embedded with `include_str!`. It needs no Node runtime and loads
nothing from another origin.

`azuniverse_ui::router(admin_bind, options)` returns routes for `/ui`, `/ui/`,
`/ui/app.js` and `/ui/app.css`. Merge them into the admin router, for example
with `azuniverse-runtime`'s `AdminServer::with_routes`. The crate serves only
those assets. It doesn't implement any admin API.

## Panels and the admin API

The UI calls only the public admin API on its own origin. Anything it does, a
script can do too. The host implements these routes, which are listed in
`azuniverse_ui::paths`:

| Panel | Routes |
| --- | --- |
| Header | `GET /status` |
| Request inspector | `GET /requests?service=&status=&path_prefix=&limit=` returning an `azuniverse-trace` request-log report |
| Clock | `GET /clock`, `POST /clock/set?at=`, `POST /clock/advance?by=`, `POST /clock/freeze`, `POST /clock/resume` |
| Faults | `GET /faults`, `POST /faults` with a JSON rule, `DELETE /faults/{id}` |
| Checkpoints | `GET /checkpoints`, `POST /checkpoints` with `{"name": ...}`, `POST /checkpoints/{name}/restore` |
| Services | `GET /discovery/services`, the `azuniverse-discovery` public snapshot |

Not every route exists yet. `azuniverse-runtime` serves `/status`, but the
others belong to the future `azuniverse` host. When a route returns `404`, `405`
or `501`, its panel says the admin server doesn't provide it.

The Services panel shows connection-string variable names, never their values.

Every mutating request carries the `x-azuniverse-ui` header (`MUTATION_HEADER`)
and a JSON body. A cross-site form post can't send either without a CORS
preflight, so hosts should require the header on mutating admin routes.

## Loopback by default

- `router` returns `UiError::RemoteBind` when the admin address isn't loopback,
  including `0.0.0.0` and `::`. Set `UiOptions { allow_remote: true }`
  (`--ui-allow-remote`) to opt in.
- Without that opt-in, asset requests must name a loopback `Host` (`localhost`,
  `127.0.0.0/8` or `[::1]`, optionally with a port). Any other host gets `403`,
  which stops DNS-rebinding pages from loading the UI.
- Every response sets a same-origin `Content-Security-Policy` with no inline
  script or style, plus `nosniff`, `DENY` framing, `no-referrer`, `no-store`,
  and same-origin opener and resource policies.

Responses are rendered with `textContent` only, so logged paths can't inject
markup.

## Features

`ui` is on by default and embeds the assets. Build with
`--no-default-features` to leave them out. `router` then returns
`UiError::Disabled`, and the host can report that the UI wasn't built.

This crate is standalone until the root workspace adopts it, and its own
`Cargo.lock` isn't committed.
