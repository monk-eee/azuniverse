# ADR-0013: Live Authenticated Storage Explorer, Queue Visibility & Universal Host Registration

- **Status:** Accepted

> **Live verification evidence (2026-12-19):** Verified end-to-end against live compiled binaries (`azuniverse`, `azuifer`, `azbus`, `azcipher`) on isolated loopback ports: all 4 services auto-registered via `AZUNIVERSE_ADMIN_URL` and appeared healthy in `/ui/api/fleet`; Storage Blobs (SharedKey create/binary upload/list/exact-byte download), Storage Queues (SharedKey count=`1` via `x-ms-approximate-messages-count` + non-destructive Base64 JSON peek), Storage Tables (`SharedKeyLite` create/insert/query), Azure Files (SharedKey share create/list), and Service Bus (`servicebus-http` AtomPub list + send + repeated non-destructive `/admin/peek` with `delivery_count == 0`) all passed with 0 errors.

## Context

[ADR-0012](0012-modern-lightweight-azuniverse-ui.md) delivered the lightweight
modern Azuniverse Workbench UI and the loopback-only `/ui/api/explore/{service}/{*path}`
proxy. Live inspection against real running emulators surfaced four visibility
gaps that prevent developers from browsing Storage and Queues out of the box:

1. **Unsigned Storage explorer calls fail with `403 AuthenticationFailed`.**
   `crates/azuniverse-ui/assets/views/storage.js` sends unsigned REST requests
   for `devstoreaccount1` through `/ui/api/explore/azuifer/...`, which forwards
   headers as-is. Real `azuifer serve` enforces Azure Storage `SharedKey` /
   `SharedKeyLite` (or SAS/OAuth) authentication on container, queue, table,
   DFS, and Files operations.
2. **Incomplete Storage and Queue visibility.**
   - Storage Explorer only exposes Blobs, Queues, and Tables — missing **Data
     Lake (DFS)** (`:10003`) and **Azure Files** (`:10004`), binary file-picker
     upload/download, queue approximate message counts
     (`x-ms-approximate-messages-count`), Base64 payload auto-decoding (default
     in official Azure Storage Queue SDKs), dequeue/clear/delete queue actions,
     and live auto-refresh.
   - `crates/azuniverse/src/explore.rs` strips `x-ms-approximate-messages-count`
     and Azure Files/DFS `x-ms-*` headers in its request/response header
     allowlists.
   - Service Bus Explorer (`servicebus.js`) calls `/admin/queues` and
     `/admin/queues/{name}/peek`, which do not exist on `azbus` — `azbus`
     actually serves Azure Service Bus AtomPub Management XML on port `10041`
     (`/$Resources/Queues`, `/$Resources/Topics`, `/{topic}/Subscriptions`) with
     live `<CountDetails>`, and lacked a non-destructive read-only admin peek
     route for active and dead-letter messages.
3. **Incomplete host discovery registration across the `az*` family.**
   `azbus`, `azguard`, and `azcrate` already honor `AZUNIVERSE_ADMIN_URL` on
   startup (`POST /discovery/register`) and deregister on graceful shutdown,
   while `azuifer` and `azcipher` did not yet auto-register. Furthermore,
   developers who start emulators standalone without exporting
   `AZUNIVERSE_ADMIN_URL` had no one-click way in the UI to discover locally
   running emulators on their default loopback ports.

## Decision and scope

### 1. Host-side loopback Azure Storage `SharedKey` signing (`crates/azuniverse/src/storage_auth.rs`)

- When `/ui/api/explore/azuifer/{*path}` forwards a request to a non-`admin`
  endpoint and the caller did not already supply an `Authorization` header (nor
  a SAS `sig=` query parameter), the `azuniverse` host signs the outbound
  loopback request on the server side using `ring::hmac` (HMAC-SHA256) and
  `base64` (both already in `Cargo.lock`, zero new external dependencies, zero
  `unsafe`):
  - **Key resolution:** `AZUIFER_ACCOUNT_KEY` environment variable (if set and
    valid Base64) for `devstoreaccount1`, falling back to the standard public
    Azurite/Azuifer `devstoreaccount1` emulator key.
  - **Clock lockstep:** `x-ms-date` is formatted from `host.clock.now()` (or
    `SystemTime::now()` when no `TestClock` is active) so signatures remain
    valid within Azuifer's ±15-minute skew window even when `TestClock` is
    shifted days forward or backward.
  - **Canonicalization:**
    - `blob`, `queue`, `dfs`, and `files` endpoints use full Azure Storage
      `SharedKey` canonicalization (`x-ms-version: 2023-11-03` default, folded
      `x-ms-*` headers, sorted query parameters).
    - `table` endpoint uses Azure Table `SharedKeyLite` canonicalization
      (`{x-ms-date}\n/{account}{raw_path}[?comp=...]`).
  - **Secret hygiene:** Account keys never enter browser JavaScript, HTML,
    `localStorage`, `/discovery/services`, or trace logs. `Authorization` is
    never echoed in proxy responses.

### 2. Full Storage & Queue visibility in Workbench UI (`crates/azuniverse-ui`)

- **Storage Explorer (`views/storage.js`)** exposes all five Azuifer services:
  - **Blobs:** container CRUD, prefix filter, clickable blob table (`Name`,
    `Size`, `Content-Type`, `ETag`), text/JSON preview + binary **Download**
    button, `<input type="file">` binary upload (bounded to `1 MiB`) + inline
    text/JSON upload, delete blob.
  - **Queues (Azure Storage Queues):** live approximate message count badge
    (`HEAD /{account}/{queue}?comp=metadata` -> `x-ms-approximate-messages-count`),
    create/delete queue, peek up to 32 messages (`MessageId`, `InsertionTime`,
    `ExpirationTime`, `DequeueCount`, raw vs. **Base64 auto-decode** + pretty
    JSON toggle), **Enqueue** (with Base64 toggle), **Dequeue (Pop)** top
    message, **Clear Queue**, and opt-in **Auto-refresh (3 s)** toggle.
  - **Tables:** table CRUD, OData `$filter` / `$top`, structured table grid +
    JSON toggle, insert & delete entities.
  - **Data Lake (DFS)** (`endpoint: "dfs"`): filesystem CRUD, recursive path
    listing, and file preview.
  - **Azure Files** (`endpoint: "files"`): share CRUD, directory/file browsing,
    create directory, upload/preview/delete files.
- **Service Bus Explorer (`views/servicebus.js`)** speaks `azbus`'s real
  AtomPub REST API on port `10041` (`endpoint: "http"`) and read-only admin
  peek on port `10042` (`endpoint: "admin"`):
  - Lists queues (`GET /$Resources/Queues`), topics (`GET /$Resources/Topics`),
    and topic subscriptions (`GET /{topic}/Subscriptions`) with live
    `<CountDetails>` badges (`active`, `dlq`, `scheduled`).
  - Supports create/delete queue via AtomPub XML, send test message via
    `POST /{entity}/messages`, receive-and-delete pop via
    `DELETE /{entity}/messages/head`, and non-destructive **Peek Active** /
    **Peek DLQ** via `GET /admin/peek/{entity}?subqueue=active|deadletter&count=32`
    plus an opt-in **Auto-refresh (3 s)** toggle.
- Expand `explore.rs` header allowlists for safe Storage/Files/DFS headers
  (`x-ms-approximate-messages-count`, `x-ms-type`, `x-ms-content-length`,
  `x-ms-write`, `x-ms-range`, `x-ms-resource-type`, `x-ms-properties`,
  `content-length`).
- Total uncompressed `azuniverse-ui` asset payload remains strictly under the
  `150 KiB` hard budget (`MAX_ASSET_BUDGET_BYTES`).

### 3. Universal opt-in host registration + explicit one-click local discovery

- **Every emulator registers via `AZUNIVERSE_ADMIN_URL`:** Add opt-in loopback
  `POST /discovery/register` + shutdown `DELETE /discovery/register/{name}` to
  **`azuifer`** (registering all active `blob`, `queue`, `table`, `dfs`,
  `files`, and `admin` endpoints) and **`azcipher`** (registering `vault` and
  `admin`), bringing all 5 products (`azuifer`, `azcipher`, `azbus`, `azguard`,
  `azcrate`) onto the exact same registration contract.
- **Explicit one-click loopback discovery (`POST /ui/api/fleet/discover`):**
  Requires `x-azuniverse-ui: 1`. Probes only the 5 well-known loopback admin
  ports (`127.0.0.1:{10005,10021,10042,10051,10061}/readyz`) for unregistered
  services and registers live emulators into discovery. Never runs unsolicited
  background scans; triggered only when the user clicks **Discover Local** in
  the Fleet view or invokes the endpoint explicitly.
- Update `examples/local-stack/up.py` so `azuifer` registrations include `dfs`
  (`:10003`) and `files` (`:10004`) alongside `blob`, `queue`, and `table`.

## Alternatives and consequences

- **Browser-side SharedKey signing (rejected):** Would require shipping or
  exposing the storage account key to the browser JS context, violating
  ADR-0012's zero-secret-in-browser invariant.
- **Disabling auth in Azuifer for UI requests (rejected):** Weakens Azuifer's
  Azure wire fidelity and creates a bypass surface; host-side signing exercises
  the real Azure Storage authentication path end-to-end.
- **Unsolicited background port scanning on `azuniverse serve` (rejected):**
  Violates Azuniverse's opt-in outbound boundary; keeping discovery explicit
  (`AZUNIVERSE_ADMIN_URL` from emulators or user-clicked **Discover Local**)
  preserves clean isolation while making standalone emulators 1-click visible.
- **Consequence:** When running `azuifer` with a custom `AZUIFER_ACCOUNT_KEY`,
  the `azuniverse` host must share that same `AZUIFER_ACCOUNT_KEY` environment
  variable (or the caller can pass an explicit `Authorization` / SAS token).

## Verification criteria

1. **SharedKey & SharedKeyLite unit tests:** Deterministic string-to-sign and
   HMAC-SHA256 signature vectors for Blob, Queue, Table (`SharedKeyLite`), DFS,
   and Files match `azuifer-core` and `azuifer-table` canonicalization rules,
   including empty `Content-Length` for `0`-byte requests, sorted query params,
   and `TestClock`-derived `x-ms-date`.
2. **Real-binary explorer proxy tests (`tests/explore_proxy.rs`):**
   - Unsigned requests to `/ui/api/explore/azuifer/devstoreaccount1?comp=list`
     arrive at the stub upstream with a valid `Authorization: SharedKey devstoreaccount1:...`,
     `x-ms-date`, and `x-ms-version` header; `table` requests carry
     `SharedKeyLite`.
   - Requests that already provide `Authorization` or a SAS `sig=` query
     parameter are NOT re-signed.
   - `x-ms-approximate-messages-count` passes through from upstream responses.
   - `POST /ui/api/fleet/discover` requires `x-azuniverse-ui: 1` (403 without),
     and registers a live loopback stub listening on a configured discovery
     probe target.
3. **UI asset budget & safety tests (`azuniverse-ui`):** All static JS/CSS/HTML
   + PNG assets stay `<= 150 KiB`, zero `innerHTML`/`eval` patterns, and
   `storage.js` / `servicebus.js` pass unit syntax & contract assertions.
4. **Downstream registration & peek tests:**
   - `azuifer` and `azcipher` integration tests verify `POST /discovery/register`
     with `x-azuniverse-ui: 1` on startup, `DELETE /discovery/register/{name}` on
     shutdown, and non-loopback `AZUNIVERSE_ADMIN_URL` refusal.
   - `azbus` integration tests verify `GET /admin/peek/{entity}` returns active
     and dead-letter messages non-destructively (`delivery_count` unchanged,
     messages remain available).

## Rollout and rollback

- **Rollout:**
  1. Merge ADR-0013 + host signing + `/ui/api/fleet/discover` + upgraded
     Storage & Service Bus Explorers in `monk-eee/azuniverse`.
  2. Merge `AZUNIVERSE_ADMIN_URL` registration PRs in `monk-eee/azuifer` and
     `monk-eee/azcipher`, and `/admin/peek` PR in `monk-eee/azbus`.
  3. Live-verify in browser against running `azuifer` + `azbus` + `azuniverse`,
     then mark ADR-0013 **Accepted**.
- **Rollback:** Revert the `storage_auth.rs` signing hook and `fleet/discover`
  route in `azuniverse`; downstream `AZUNIVERSE_ADMIN_URL` registration and
  `/admin/peek` are strictly opt-in and backwards compatible with existing
  standalone workflows.
