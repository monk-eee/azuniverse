# ADR-0017: Check Host and Origin on every admin listener

- **Status:** Accepted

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
- A listener that isn't bound to loopback also answers IP addresses,
  single-label names and names under `.localhost`, `.internal`, `.local`,
  `.invalid` or `.test`. Public DNS never serves those. Compose services and
  FSTOP packs call their peers that way.
- `Origin`, when present, must be `http://` plus the same name and port.
- The `Host` port may differ from the bound port, because containers publish
  listeners on other ports. The `azuniverse` host still requires its own port
  with `require_port`.
- `/healthz` and `/readyz` skip the `Host` rule when there is no `Origin`.
  Container probes send a service name or an IP address, and the answer
  is one word.
- Refusals are 403 with a JSON body. A `Host` refusal names the flag; an
  `Origin` refusal says to open the API directly.

The policy covers the routes given to `Admin::with_routes`. Routes added to
the router that `into_router` returns are not checked. A wrapper type would
prevent that mistake, but would break the public API in a patch release.
Products that call `serve_admin` never hold that router.

The host's `/ui` pages keep their own loopback-only `Host` check. A name added
with `--allow-admin-host` reaches the API; the pages also need
`--ui-allow-remote`.

`AdminAccess::check` doesn't need `axum`, so a product with its own server
uses the same rule. `AdminAccessArgs` gives products the same flag. A product
passes in the value of its own environment variable.

This is not authentication. Any local program can still call an admin API.
Data listeners need a wider rule, because SDKs and containers reach them by
account, vault, registry and service names. `DataHosts` accepts IP addresses,
single-label names and private suffixes, which another website can't point at
this machine, plus the names a product adds. It doesn't check `Origin`: browser
apps use data APIs through each service's CORS rules. Each product decides
whether to call it and answers in its own error format.

## Alternatives and consequences

- **Only in the host binary.** Rejected: products run alone.
- **Off by default.** Rejected: people who need it would not know to turn it on.
- **Accept private names on every listener.** Rejected: another container
  can't reach a loopback listener, so nothing needs them there.
- **Require the flag in containers, or set it in each image.** Rejected: the
  service name belongs to whoever writes the Compose file, so an image default
  can't know it, and users would learn about the flag from a 403.
- **Require the bound port everywhere.** Rejected: it breaks remapped
  container ports. A page on another local port is refused by `Origin` anyway.
- **A required custom header.** Rejected: it breaks `curl` and existing
  scripts, and doesn't cover reads.

An internet site can't point a private name at this machine. Someone on the
same local network who answers name lookups might. That applies to every
listener that isn't on loopback, whether it is published from a container or
started with `--bind 0.0.0.0`. The whole admin API is at stake, which in
Azguard includes minting tokens. Publishing on `127.0.0.1` stops direct access
from other machines. It doesn't stop this case, which we accept because it
needs an attacker on the same network and a page open in the user's browser.

A caller that uses a public name,
or reaches a loopback listener as `host.docker.internal`, gets 403 until the
operator adds the name. This changes behavior in a patch release because it
closes a security gap; no Rust API changes incompatibly.

## Verification criteria

- A foreign `Host`, a foreign or `null` `Origin`, and repeated headers get 403
  on shared, product and unknown routes, and the product handler doesn't run.
- A refusal arrives while the request body is still outstanding.
- Loopback names work on any port with no `Origin` or the same one.
- `/healthz` and `/readyz` answer any `Host` without an `Origin`.
- A service name reaches a non-loopback listener without a flag, and is refused
  on a loopback listener, including `::ffff:127.0.0.1`.
- `--allow-admin-host` accepts exactly the listed names.
- The host binary still refuses another port.
- `DataHosts` refuses public names, lookalikes and repeated or malformed hosts,
  and accepts Compose names, IP addresses and the names a product adds.

## Rollout and rollback

Ships in v0.3.4. Products that call `serve_admin` (Azguard, Azbus and Azcrate)
get the rule when they update their pin. Azcipher, Azuifer and Azforge run
their own admin server, so each has to call `AdminAccess::check` or an
equivalent of its own. Every product adds the flag in the same change. To roll
back, pin the previous version.
