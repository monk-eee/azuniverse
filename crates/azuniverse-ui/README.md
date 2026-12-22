# Azuniverse UI

The optional admin web UI from section 7 of the
[platform specification](../../docs/specs/azuniverse.md). It's static HTML, CSS
and JavaScript embedded with `include_str!`. It needs no Node runtime and loads
nothing from another origin.

`azuniverse_ui::router(admin_bind, options)` returns routes for `/ui`, `/ui/`,
`/ui/app.js`, `/ui/app.css`, `/ui/logo.png` and the embedded `/ui/views/`
modules. Merge them into the admin router, for example
with `azuniverse-runtime`'s `AdminServer::with_routes`. The crate serves only
those assets. It doesn't implement any admin API.

## Workbench checks

`uv run scripts/audit-file-size.py --base origin/main` reports the uncompressed
size of each asset and the change from that revision, including deleted assets.
`cargo test --locked -p azuniverse-ui --all-features -- --nocapture` checks
that the host embeds the files verbatim and prints their sizes. The earlier
`MAX_ASSET_BUDGET_BYTES` constant remains available for source compatibility;
it is deprecated and no longer enforced.

For an interactive comparison, use the offline [Chromium test prerequisites](../../tests/azforge-browser/README.md)
and two local release builds. From the workspace root run:

```sh
node tests/workbench.cjs "$CANDIDATE_BIN" "$BASELINE_BIN"
```

The baseline is optional. Each trial opens a fresh context with caching off,
loads the loopback Fleet Overview, times the frame after the status cards
and enabled Refresh button appear, then checks keyboard navigation to Trace
Stream. Seven trials per profile alternate build order. The script reports
individual times, medians and system CPU load for an unthrottled run, 4× CPU
slowdown, and a simulated 1 Mbit/s down, 0.5 Mbit/s up, 150 ms latency link.
It does not enable remote access. Compare the spread before attributing a
change to the UI. The candidate must also retain keyboard focus through
delayed Fleet and Trace responses. Chromium and Node are test tools only.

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
| Git Explorer | `GET /ui/api/fleet` and `GET /ui/api/explore/azforge/explorer/repos…?__endpoint=admin` |

Not every route exists on every server. `azuniverse-runtime` serves `/status`,
and the remaining routes are served by the optional `azuniverse` host (or by
products that opt into them). When a route returns `404`, `405` or `501`, its
panel says the admin server doesn't provide it.

The Services panel shows connection-string variable names, never their values.

For large repositories, use **Load more** below branches, commits, files
or diffs. Git Explorer keeps the selected commit while you read. If the
branch list changes between pages, it refreshes the list. Storage shows
the first 16 KiB of a file. Choose **Download** to save the whole file or
an OCI layer without loading it into the page.

### Storage uploads

Azure Files uploads write a temporary sibling, then rename it over the
destination. The host watches the browser connection and checks the file's
identity under a lease before removing an abandoned upload. If the host or
storage service stops, manual cleanup may still be needed.

Data Lake uploads require Azuifer's Blob and DFS endpoints. They commit in
place to preserve the existing owner, group and ACL. This is specific to
Azuifer 0.5.3: [Azure's known issues](https://learn.microsoft.com/en-us/azure/storage/blobs/data-lake-storage-known-issues#blob-storage-apis)
rule out block-list overwrites of files created through DFS.

Blob uploads above 256 MiB stage blocks in parallel and commit the block list
only when all writes succeed. Azuifer's configured assembled-size limit still
applies. To exercise all three endpoints with synthetic data, use the Chromium
prerequisites above and run `node tests/storage.cjs "$HOST_BIN" "$AZUIFER_BIN"`
with Azuifer 0.5.3. The test starts both services in memory on loopback.
Append `wire` to check delayed rejection bodies and offline errors instead.

### Azforge implementation requirement

[ADR-0014, track D](../../docs/adr.d/0014-azforge.md#integration) requires
optional, read-only browsing of the same local repositories that Git clients
use. This is a development integration, not a published Azforge version or
a provider compatibility claim.

1. With `azforge` on `PATH`, run `azuniverse up --with azforge --in-memory`.
   For separate processes, start `azuniverse serve --in-memory`. Set `AZUNIVERSE_ADMIN_URL` in the
   Azforge process environment to the host's printed loopback admin URL,
   then run `azforge serve`. Alternatively, use **Discover Local** in Fleet
   Overview for standalone defaults (Git 10070, admin 10071).
2. Open `/ui/#azforge` on the host. **Find repositories** searches part
   of a GitHub `owner/repository` or Azure Repos `organization/project/repository`
   path when you press Enter or choose **Search**. Clear the field and submit
   to see all groups again. **Next repositories** and **Previous repositories**
   page through matches. This needs Azforge's `q` filter and `nextCursor` support.
   Select a repository and a branch or tag. Select
   a commit to inspect **Files** or its first-parent **Diff**. **Refresh**
   re-reads the selected ref after a push and keeps an older selected commit.
   Refs beyond the first page require Azforge's `branch` and `tag` selectors.
   The visible view checks fleet
   health every ten seconds and reconnects after re-registration.
3. A **Symlink** shows the stored target as text. A **Submodule** shows
   its recorded commit without fetching anything. Names Azforge marks
   `lossy` contain invalid UTF-8. Use Git to open those paths: the displayed
   name could identify a different file.
4. Use **Copy clone URL** only for the credential-free loopback Git address.
   The explorer uses the separate admin endpoint for all reads. Permission
   labels describe synthetic fixtures, not grants. No login or token is
   required by the view. Use only synthetic repositories: source and diffs
   are displayed as plain text, not scanned for secrets.

The host registry replaces announcements by service name. Readiness and
version use `/readyz` and `/status`; graceful deregistration removes the
live card. Git execution, authorization, fixture data and provider APIs
stay in Azforge.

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

## Transport-agnostic API

Hosts that do not use `axum` (for example `arty` + `routerama` emulators) can
disable the `axum` feature (`default-features = false, features = ["ui"]`) and
serve the same assets and security invariants directly:

- `asset(path: &str) -> Option<Asset>` and `ASSETS: &[Asset]` expose each
  embedded `{ path, content_type, body }` for `/ui`, `/ui/`, `/ui/app.js`,
  `/ui/app.css` and the view modules.
- `SECURITY_HEADERS: &[(&str, &str)]` and `CONTENT_SECURITY_POLICY` supply the
  exact security headers required on every UI and `403` response.
- `validate_bind(admin_bind, options)` enforces loopback-by-default bind
  validation and returns `UiError::RemoteBind` without opt-in.
- `validate_host(host: Option<&str>, allow_remote: bool) -> bool` and
  `is_loopback_host(host: &str) -> bool` enforce the `Host` DNS-rebinding guard;
  rejected requests return `403` with `FORBIDDEN_CONTENT_TYPE`,
  `FORBIDDEN_BODY`, and `SECURITY_HEADERS`.

## Features

Both `ui` and `axum` are enabled by default (`default = ["ui", "axum"]`):

- `ui` embeds the static HTML, CSS, and JavaScript assets and enables `Asset`,
  `ASSETS`, and `asset`.
- `axum` enables the optional `axum` dependency and the `router(admin_bind,
  options)` helper.

Build with `--no-default-features --features ui` to serve the embedded assets
without pulling in `axum`. Build with `--no-default-features --features axum`
to omit the assets; `router` then returns `UiError::Disabled`, and the host can
report that the UI wasn't built.
