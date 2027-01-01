# ADR-0012: Lightweight Modern Azuniverse UI — Full-Family Resource Explorers & Control Plane

- **Status:** Accepted
- **Date:** 2026-12-18

## Context

The `az*` local Azure emulator family now spans five standalone products alongside the optional `azuniverse` host binary ([ADR-0010](0010-host-binary.md)):

| Product | Default ports | Live protocol surface |
| --- | --- | --- |
| **Azuifer** | `10000`–`10005` | Azure Storage (Blob, Queue, Table, DFS, Files) + admin |
| **Azcipher** | `10020`–`10021` | Azure Key Vault (Secrets, Keys, Certificates) + admin |
| **Azbus** | `10040`–`10042` | Azure Service Bus (AMQP 1.0, AtomPub/HTTP queues, topics, subscriptions, DLQ) + admin |
| **Azguard** | `10050`–`10051` | Microsoft Entra ID (OIDC/JWKS, OAuth 2.0, Managed Identity, token mint, key rotation) + admin |
| **Azcrate** | `10060`–`10061` | Azure Container Registry / OCI Distribution v2 (`/v2/*`, `/acr/v1/*`, seeding) + admin |

Today, [`azuniverse-ui`](../../crates/azuniverse-ui/README.md) ships a minimal static admin panel covering only `/status`, `/requests`, `/clock/*`, `/faults`, `/checkpoints`, and `/discovery/services`. Developers running the full local stack have no unified, visually modern workbench to browse blobs, inspect Key Vault secrets/keys/certs, peek Service Bus dead-letter queues, mint and decode Entra JWTs against `TestClock`, or inspect OCI/ACR repositories and manifests — without installing heavyweight external tools (Azure Storage Explorer, Postman, or a separate Node/Electron app).

At the same time, Azuniverse's core architecture forbids platform crates from knowing Azure service internals, forbids Node/npm build chains in Rust releases, and requires strict loopback, CSP, XSS, and secret-redaction guarantees.

## Decision

Upgrade `azuniverse-ui` and the optional `azuniverse` host binary to deliver a **maximal-capability, minimal-footprint modern web workbench** embedded directly inside the single Rust binary, governed by four non-negotiable pillars:

### 1. Zero-Node, zero-bundler, ultra-lightweight frontend

- **Pure embedded static assets** (`include_str!` / `include_bytes!`): semantic HTML, modern CSS (custom properties, CSS Grid/Subgrid, container queries, native `<dialog>`, light & dark system themes + manual toggle), and clean vanilla ES modules (`type="module"`).
- **Hard size budget:** total embedded UI payload (HTML + CSS + JS + SVG icons) stays **<= 150 KiB uncompressed** (<= 45 KiB gzipped), with **zero** Node toolchain, zero npm packages, zero external CDNs, and zero web-font fetches.
- **Strict security invariants preserved:**
  - `Content-Security-Policy`: `default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
  - DOM construction uses `document.createElement` + `textContent` exclusively (**zero** `innerHTML`, `outerHTML`, or `insertAdjacentHTML`), preventing markup injection from logged paths, blob names, queue payloads, or manifest annotations.
  - Every mutating request carries `x-azuniverse-ui: 1` (`MUTATION_HEADER`) + `application/json` (or explicit binary upload content type) to block cross-site form posts.
  - Loopback-only by default (`127.0.0.1` / `::1`) with `Host` DNS-rebinding rejection (`403`), opt-in `--ui-allow-remote` only when explicitly requested.
  - Zero credentials, SAS tokens, or secret values persisted to `localStorage` or `sessionStorage`.

### 2. Strict service decoupling via a loopback protocol-explorer bridge

`azuniverse-ui` remains a **pure static-asset and security-guard crate** with zero dependencies on product crates or product databases.

To let the single-origin UI (`connect-src 'self'`) explore every running emulator without CORS hacks, direct SQLite access, or service logic leaking into library crates, the optional `azuniverse` host binary (`crates/azuniverse`) exposes an **allowlisted, loopback-only explorer proxy** under `/ui/api/explore/{service}/{*path}`:

- **Target containment:** `{service}` must resolve to a live service registered in `azuniverse-discovery` (or explicitly configured via `--discover-ports` / loopback defaults) whose target URL is strictly loopback (`127.0.0.1`, `[::1]`, or `localhost`). Names under `.localhost`, which RFC 6761 reserves for loopback and which products register for [per-name leaves](0026-select-local-leaves-by-server-name.md), also qualify; the host dials loopback for them without the system resolver and verifies TLS against the name. Arbitrary hostnames, non-loopback IPs, and upstream redirects are refused (`403`/`502`), preventing SSRF.
- **Protocol fidelity:** The host speaks only each product's **real Azure/OCI/admin HTTP API** (using `azuniverse-http` + the host's local CA when a product serves HTTPS), never private IPC or SQLite files.
- **Bounded & redacted by default:**
  - Explorer responses are capped at **1 MiB** for interactive previews (larger blobs/layers stream as explicit downloads with byte-range preview rather than loading into browser memory).
  - Key Vault secret values and Azguard bearer tokens are **masked by default** in the UI (`••••••••`) and revealed only on explicit user click (`x-azuniverse-ui` required) with auto-hide on navigation.
  - The host's `/requests` log never records revealed secret bodies or authorization headers.

### 3. Modern, minimal UX architecture ("calm, dense, fast")

- **Layout:** Crisp, high-contrast dark/light design system with a collapsible left rail showing live green/amber/red health dots for each discovered product, a pinned **Global Control Bar** (live `TestClock` readout + Freeze/Advance `+5m`/`+1h` controls, active fault badge, refresh/live-tail toggle), and a split master-detail workspace.
- **Command Palette (`Ctrl+K` / `Cmd+K`):** Instant keyboard navigation across all discovered services, resources, faults, clock controls, and copy-ready CLI snippets (`curl`, `oras`, `az`, env exports).
- **Zero-clutter graceful degradation:** Any product that is not running appears softly dimmed with its one-line launch command (`azuifer serve`, `azcrate serve`, etc.); any unsupported admin route (`404`/`405`/`501`) renders an honest capability pill rather than broken chrome.

### 4. Seven first-class workspaces

| Workspace | Target product & protocol | Capabilities |
| --- | --- | --- |
| **1. Fleet & Control Plane** | `azuniverse` + all discovered `/healthz`, `/readyz`, `/status`, `/metrics`, `/clock/*`, `/faults`, `/checkpoints` | Live topology cards, uptime/RPS/error sparklines, global `TestClock` bar with fan-out status per product, interactive FIFO **Fault Studio** (`429 Retry-After`, `503`, latency, mid-stream reset with remaining-hit countdown), and checkpoint save/restore |
| **2. Storage Browser** | **Azuifer** (`10000`–`10004` Azure Storage REST) | **Blob:** container list, virtual-folder prefix tree, upload/download, properties/metadata/tags, inline JSON/text/image preview (<= 1 MiB). **Queue:** queue list, peek/enqueue/dequeue/clear messages. **Table:** table list, OData filter query & entity inspector. **DFS/Files:** directory & share listing |
| **3. Key Vault Inspector** | **Azcipher** (`10020` Key Vault REST) | **Secrets:** list, version history, attributes (`exp`/`nbf`/`enabled`), create/rotate synthetic test secret, masked value with click-to-reveal. **Keys:** list, key type/size/ops, public JWK viewer. **Certificates:** subject, SANs, thumbprint, validity window vs `TestClock` |
| **4. Service Bus Explorer** | **Azbus** (`10041` AtomPub/HTTP + admin) | Queues, Topics & Subscriptions with active, scheduled, and **dead-letter** message counts; peek active & DLQ messages (headers, broker properties, JSON/text body); send synthetic test message and replay/purge DLQ items |
| **5. Entra ID & Token Workbench** | **Azguard** (`10050`–`10051` OIDC/OAuth2/admin) | OIDC discovery & RS256 JWKS viewer with one-click zero-downtime key rotation (`POST /admin/keys/rotate`); seeded tenant/app/role overview; interactive **Token Minter** (`POST /admin/tokens/mint`) with live decoded JWT header/claims panel and `exp`/`nbf` validity indicator against `TestClock` |
| **6. Container Registry Browser** | **Azcrate** (`10060`–`10061` `/acr/v1/*`, `/v2/*`, admin) | Repository catalog (`/acr/v1/_catalog`), tag explorer (`/_tags`), manifest inspector (`/_manifests`, digest, size, mediaType, architecture/os, layer tree), seed receipts (`file_sha256` vs `manifest_digest`), and copy-ready `oras pull` / `podman pull` immutable digest commands |
| **7. Unified Redacted Trace Stream** | All discovered `/requests` endpoints | Merged, time-sorted request log correlated by `x-ms-request-id` / `traceparent`, filterable by product, HTTP status class, method, and path prefix; strictly redacted |

## Tracks & Dependencies

Implementing ADR-0012 before cutting the next `Azuniverse` release (`v0.3.0`) proceeds in four bounded, independently reviewable PRs:

| Track | Scope | Prerequisite | Status |
| --- | --- | --- | --- |
| **T1: Host explorer proxy & discovery snapshot** | Add loopback-only `/ui/api/explore/{service}/{*path}` proxy, SSRF/redirect guards, 1 MiB response cap, CA trust wiring, and multi-product `/ui/api/fleet` health aggregator in `crates/azuniverse` | None | Pending |
| **T2: Modern UI shell, Fleet, Clock, Faults & Trace Stream** | Rebuild `crates/azuniverse-ui/assets/` with modern dark/light CSS design system, left rail, `Cmd/Ctrl+K` palette, Fleet topology, global `TestClock` bar, Fault Studio, Checkpoints, and Unified Trace Stream (`<= 150 KiB` total) | T1 | Pending |
| **T3: Storage (`Azuifer`), Key Vault (`Azcipher`) & Service Bus (`Azbus`) explorers** | Add pure vanilla ES-module explorer views for Blob/Queue/Table/Files, Secrets/Keys/Certs (click-to-reveal), and Queues/Topics/Subscriptions/DLQ over `/ui/api/explore/*` | T2 | Pending |
| **T4: Entra ID (`Azguard`) & Registry (`Azcrate`) explorers + browser E2E gate** | Add OIDC/JWKS/Token Workbench and OCI/ACR Registry Browser views + headless browser CSP/XSS/explorer verification tests and mark ADR-0012 Accepted | T2 | Pending |

Tracks T3 and T4 are independent once T2 merges and can run in parallel with zero file overlap.

## Alternatives considered

1. **React / Svelte / Vite SPA compiled with Node/npm:** Rejected. Violates Azuniverse's zero-Node build constraint, complicates cross-OS reproducible builds and SPDX SBOM auditing, and adds megabytes of bundle weight for a local developer workbench.
2. **Separate Electron / Tauri desktop application:** Rejected. Adds a second distribution pipeline and heavy runtime footprint when every developer already has a browser and `azuniverse serve` already binds `127.0.0.1:10010/ui`.
3. **Direct browser fetches to each product port (`10000`, `10020`, `10041`, `10050`, `10060`):** Rejected. Requires weakening `connect-src 'self'` CSP and adding permissive CORS headers across every emulator's data plane, which would violate Azure protocol fidelity and weaken browser isolation.
4. **Reading product SQLite files directly from `azuniverse`:** Rejected. Violates the foundational boundary that products own their storage schemas and cross-component interaction uses real Azure/OCI protocols only.

## Consequences

- **Positive:** Developers get a single-binary, instant-load, genuinely modern local Azure Portal covering Storage, Key Vault, Service Bus, Entra ID, and Container Registry alongside shared `TestClock`, fault injection, and redacted traces — with zero Node dependencies and zero external network requests.
- **Positive:** Because the UI speaks real Azure/OCI REST endpoints through the host's loopback explorer proxy, every UI interaction simultaneously validates each emulator's real wire contract.
- **Accepted trade-offs:**
  - Interactive previews are bounded to `1 MiB` (large blobs and OCI layers download rather than render inline).
  - Pure vanilla ES modules require disciplined modular decomposition (one module per explorer under `crates/azuniverse-ui/assets/views/`, keeping every file well below the 1,000-line watch band).
  - `Azuniverse` will hold its next tagged release (`v0.3.0`) until ADR-0012 is accepted and Tracks T1–T4 are implemented and verified.

## Verification criteria

Every criterion below is falsifiable and required before ADR-0012 transitions to **Accepted** and before cutting the next `Azuniverse` release:

1. **Asset & dependency budget:** Automated unit test in `azuniverse-ui` asserts total uncompressed embedded assets `<= 150 KiB`, zero external URLs (`http://`/`https://` outside help text), zero occurrences of `innerHTML` / `outerHTML` / `insertAdjacentHTML` / `eval(` in JS assets, and zero Node/npm build artifacts.
2. **Security & SSRF tests:** Integration tests in `crates/azuniverse` prove `/ui/api/explore/*` refuses non-loopback targets (`403`), refuses unregistered services (`404`), blocks upstream redirects (`502`), enforces `1 MiB` preview caps, requires `x-azuniverse-ui` on mutations, preserves strict `CONTENT_SECURITY_POLICY` headers, and never logs revealed secret bodies or tokens to `/requests`.
3. **Live protocol explorer tests:** Real-binary / mock-endpoint integration tests prove each of the 5 explorer views (Azuifer, Azcipher, Azbus, Azguard, Azcrate) renders real discovered resources, handles stopped/absent products gracefully, and exercises `TestClock` and `Faults` end-to-end.
4. **Browser smoke verification:** Headless browser check verifies zero console errors, zero CSP violations, zero external network requests, working dark/light theme, `Cmd/Ctrl+K` palette, and responsive layout across desktop and narrow viewports.
