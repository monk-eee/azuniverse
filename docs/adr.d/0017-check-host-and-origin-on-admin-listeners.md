# ADR-0017: Check Host and Origin on every admin listener

- **Status:** Proposed

## Context

Products bind their admin listener to loopback, which keeps other machines
out. It does not keep out web pages open on the same machine. The host
binary checks `Host` and `Origin` from v0.3.3, but the products serve
`azuniverse_runtime::Admin` without that check. Each product writing its own
copy would drift.

## Decision and scope

`azuniverse-runtime` owns one policy, `AdminAccess`. `Admin::into_router`
applies it to every route, unknown path and upgrade, before routing and
before the body is read. It is on by default and has no switch to turn it off.

- `Host` must be `localhost`, a loopback address or an exact name the
  operator added with `--allow-admin-host NAME`. HTTP/2 `:authority` and
  absolute-form URIs count too, and must agree with `Host`.
- `Origin`, when present, must be `http://` plus the same name and port.
- The `Host` port may differ from the bound port, because containers publish
  listeners on other ports. The `azuniverse` host still requires its own port
  with `require_port`.
- `/healthz` and `/readyz` skip the `Host` rule when there is no `Origin`.
  Container probes send a service name or an IP address, and the answer
  is one word.
- Refusals are 403 with text that names the flag.

`AdminAccess::check` doesn't need `axum`, so a product with its own server
uses the same rule. `AdminAccessArgs` gives products the same flag. A product
passes in the value of its own environment variable.

This is not authentication. Any local program can still call an admin API.
Data listeners are out of scope: Azure SDKs address them by account, vault
and registry names that only the product knows.

## Alternatives and consequences

- **Only in the host binary.** Rejected: products run alone.
- **Off by default.** Rejected: people who need it would not know to turn it on.
- **Accept any single-label name.** This would keep Compose service names
  working, but it trusts names nobody chose. One flag states the choice.
- **Require the bound port everywhere.** Rejected: it breaks remapped
  container ports. A page on another local port is refused by `Origin` anyway.
- **A required custom header.** Rejected: it breaks `curl` and existing
  scripts, and doesn't cover reads.

A caller that uses a name such as `http://azguard:10051` gets 403 until the
operator adds the name. This changes behavior in a patch release. We accept
that because it closes a security gap; no Rust API changes incompatibly.

## Verification criteria

- A foreign `Host`, a foreign or `null` `Origin`, and repeated headers get 403
  on shared, product and unknown routes, and the product handler doesn't run.
- A refusal arrives while the request body is still outstanding.
- Loopback names work on any port with no `Origin` or the same one.
- `/healthz` and `/readyz` answer any `Host` without an `Origin`.
- `--allow-admin-host` accepts exactly the listed names.
- The host binary still refuses another port.

## Rollout and rollback

Ships in v0.3.4. Products get the rule when they update their pin, and add
the flag in the same change. To roll back, pin the previous version.
