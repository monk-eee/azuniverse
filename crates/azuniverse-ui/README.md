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
delayed Fleet and Trace responses, and its **-1h** button must move the host's
test clock back. Chromium and Node are test tools only.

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

Data Lake and Azure Files write a temporary file in the destination folder
and rename it only after all writes succeed. Cancel, failure and closing
the page trigger cleanup. If the browser is killed or power is lost, use
**Delete** on the leftover `.upload-*` file after checking the upload has stopped.

New Data Lake files inherit the folder's default access rules. Replacements
keep the file's owner, group, ACL, content type and metadata. Data Lake
checks the destination ETag at rename. Azure Files supports a check only
before rename, so avoid simultaneous edits to the same file there.

Blob uploads above 256 MiB stage blocks in parallel and commit the block list
only when all writes succeed. Azuifer's configured assembled-size limit still
applies. To exercise all three endpoints with synthetic data, use the Chromium
prerequisites above and run `node tests/storage.cjs "$HOST_BIN" "$AZUIFER_BIN"`
with Azuifer 0.5.3. Its Blob check expects that release's default upload limit
to reject one oversized `PUT`; it does not test the current default limits.
The test starts both services in memory on loopback.
Append `wire` to check delayed rejection bodies and offline errors instead.

### Git Explorer

See what your build pushed to [Azforge](../../docs/local-stack.md#optional-local-git-with-azforge),
a local stand-in for GitHub and Azure Repos. With Git and `azforge` on your
`PATH`, run `azuniverse up --with azforge --in-memory`.

Open [Git Explorer](http://127.0.0.1:10010/ui/#azforge). In **Find repositories**,
type part of a GitHub `owner/repository` or Azure Repos
`organization/project/repository` path and press Enter or choose **Search**.
Use **Next repositories** and **Previous repositories** to page through matches.
Clear the field and submit to see all groups again.

Try `octo/docs` in the sample repositories.
Switch from `main` to `preview` and open `README.md` to see the difference.
Pick a commit and choose **Files** to browse
that version or **Diff** to see what changed since its first parent.

A **Symlink** shows the stored target as text. A **Submodule** shows
its recorded commit without fetching anything. Names Azforge marks
`lossy` contain invalid UTF-8. Use Git to open those paths: the displayed
name could identify a different file.

The explorer is read-only. **Copy clone URL** gives you the local address
without credentials. Push with Git, then click **Refresh** to see your commit.
If you selected an older commit, **Refresh** keeps it selected. While visible,
the explorer checks fleet health every ten seconds and reconnects after
Azforge registers again.

The permission labels describe the sample accounts. You don't need a token
to browse, and the explorer shows file contents as they are. Keep real code
and secrets out of these repositories.

Every mutating request carries the `x-azuniverse-ui` header (`MUTATION_HEADER`)
and a JSON body. A cross-site form post can't send either without a CORS
preflight, so hosts should require the header on mutating admin routes.

## Loopback by default

- `router` returns `UiError::RemoteBind` when the admin address isn't loopback,
  including `0.0.0.0` and `::`. Set `UiOptions { allow_remote: true }`
  (`--ui-allow-remote`) to opt in.
- Without that opt-in, asset requests must name a loopback `Host` (`localhost`,
  `127.0.0.0/8` or `[::1]`, optionally with a port). Any other host gets `403`,
  which stops DNS-rebinding pages from loading the UI. In the `azuniverse`
  host, `--allow-admin-host NAME` admits the name to the API, not the pages.
  To open the Workbench by that name, also pass `--ui-allow-remote`.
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

To check both cases with Node 22+, `playwright-core` and its Chromium, Firefox
and WebKit builds, use a test machine where `workbench.test` resolves to
`127.0.0.1`. Run `node tests/workbench-host.cjs "$HOST_BIN"` from the workspace
root. The test keeps the listener on loopback.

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
