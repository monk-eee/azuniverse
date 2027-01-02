# ADR-0033: Issue product certificates from the host CA

- **Status:** Proposed

## Context

`azuniverse up` starts each product with the same options: `serve`,
`--shutdown-on-stdin-eof`, `--location` or `--in-memory`, and the test clock
and fault injection controls. Two released products need more than that, so
`up` couldn't start them:

- Azcipher 0.3.0 refuses to serve until it is given a TLS choice:
  `--tls-generate`, `--tls-cert` with `--tls-key`, `--tls-pfx`, or
  `--insecure-http`. A supplied certificate must name every vault host,
  `<vault>.vault.<suffix>`, where the suffix defaults to `azcipher.localhost`
  and `--name-suffix` changes it.
- Azcrate 0.2.0 serves HTTPS by default and requires `--registry <ORIGIN>`,
  the upstream OCI registry it mirrors. No default is right for every user.

Azcipher also checks a bearer token on every data-plane request. By default it
accepts any well-formed token; with `--auth jwks`, `--jwks-url` and
`--jwks-issuer` it accepts only tokens signed by keys at that URL. Without a
token it answers `401` with a standard `Bearer` challenge naming the
resource, as Key Vault does. The Workbench sends no token, so its Key Vault
page got `401`. Discovery announcements carry no token issuer, and Azguard's
only credential-free mint is its own admin route, so the Workbench can't get a
token from Azguard without Azguard-specific code.

The Workbench explorer trusts only the host's local CA (ADR-0012) and checks
the name the product registered. A product that made its own CA with
`--tls-generate` therefore can't be opened from the Workbench, and
`--insecure-http` gives up the HTTPS the SDKs expect.

The host must not learn Azure service semantics ([ADR-0002](0002-extract-service-independent-platform.md)),
so it can't special-case Azcipher or Azcrate in its launch code. The CA's
private key is in the host's data folder, private to the user
([ADR-0021](0021-keep-keys-and-databases-private.md)); copying it to each
product would widen where it lives.

## Decision and scope

`azuniverse-discovery` gains launch entries: data that says which extra
options a family product takes from `up`. An entry names the executable and
optionally:

- a TLS entry: the options that take a PEM certificate chain and key, and the
  names the certificate covers besides `localhost`, `127.0.0.1` and `::1`. Each
  name is `localhost`, a name under `.localhost`, or a one-label wildcard under
  it. Azcipher's entry names `*.vault.azcipher.localhost` and
  `*.vault.localhost`, so one leaf covers every vault host.
- settings: a key, the option that takes its value, and whether the product
  can't start without it. Azcrate's `registry` setting, which maps to
  `--registry`, is required and has no default. Azcipher's optional
  `name-suffix` maps to `--name-suffix`.
- a token-issuer entry: the switches that make the product validate tokens
  against a JWKS, and the options that take the JWKS URL and the accepted
  issuer. Azcipher's entry is `--auth=jwks`, `--jwks-url` and
  `--jwks-issuer`.

`up` applies every entry the same way:

- `--product-setting PRODUCT.KEY=VALUE` passes a setting as `--flag=value`.
  A product, key or value the entry doesn't allow is refused before anything
  starts. A product missing a required setting is skipped with a message that
  names the option to add; the rest of the stack starts.
- `--tls-name PRODUCT=NAME` adds a name to that product's certificate. Only
  loopback addresses and names under `.localhost` are accepted, so the CA never
  vouches for a real host. It covers a custom `--name-suffix`.
- For a product with a TLS entry, `up` loads the host's local CA and issues a
  leaf that lasts 7 days (capped at the CA's own expiry). It writes the
  private key with the user-private file helper and the public chain to
  `product-tls.d/` in the host's data folder, then passes both paths with the
  entry's options. Each `up` issues new leaves, so nothing needs renewing
  while the stack is stopped. The CA key stays in the host folder.
- For a product with a token-issuer entry, when the host's issuer runs, `up`
  passes the entry's switches, `<identity>/jwks` and the host's issuer. With
  `--no-identity` it passes none of them and says so; the product keeps its
  own sign-in settings.
- `up` always passes `--location <host data>/<product>`, with `--in-memory`
  when the host runs in memory, so files a product still writes stay in the
  host's folder rather than the working directory.

The explorer answers a challenge, generically, at most once. When a product
responds `401` with a standard `Bearer` challenge that names a `resource`,
`resource_id` or `scope`, the explorer mints a token from the host's issuer
with that audience (without a `/.default` suffix) and sends the request once
more. It does so only when all of these hold:

- `up` started the product in this host process;
- the target is loopback, as for every explorer request, and not the
  product's admin endpoint;
- the caller sent no `Authorization` of its own, so a caller's token is never
  replaced; and
- the request body has a known length of at most 1 MiB, which the explorer
  keeps so it can send it again.

The token goes only into that one upstream request. The host doesn't log it,
record it in the request log, or return it to the browser. It names a fixed
Workbench identity and no roles.

`azuniverse-tls` gains `LocalCa::issue_server_for`, which takes the leaf
lifetime. `LocalCa::issue_server` keeps its 30-day lifetime. Products, their
flags and their registration are unchanged.

## Alternatives and consequences

- **Copy the host CA's bundle into each product's folder** so the product
  issues its own leaves. Products then need no new names, but the CA key would
  live in as many places as there are products, against ADR-0021.
- **Start Azcipher with `--insecure-http` and Azcrate with a default
  registry.** Simple, but the Workbench and SDKs lose HTTPS, and a default
  upstream would send a user's pulls somewhere they didn't choose.
- **Special-case each product in `up`.** Smallest change, but it puts service
  knowledge in platform code and grows with every product.
- **Start Azcipher with `--auth off` for the Workbench.** The Key Vault page
  works, but sign-in is off for every client, and the documented recipe
  would teach a weaker setting than Azure's.
- **Get the Workbench's token from a running Azguard.** Announcements have no
  issuer field, and Azguard's credential-free mint is its own admin route, so
  the platform would need Azguard-specific code.

Costs accepted: entries can drift from a product's real options. A test ties
each entry to a released `[[product]]` in `docs/family.toml`, and the
real-binary check below catches a renamed option. A product that serves a
name outside `.localhost` can't get it from `up`; it must be started on its
own. Under `up`, Azcipher accepts only tokens from the host's issuer, so a
client that signs in with Azguard or real Entra ID must start Azcipher on its
own with the matching `--jwks-url`. Any local process can get a host token
from the loopback issuer, as before; the challenge answer adds no new way to
get one.

## Verification criteria

- `crates/azuniverse/tests/up.rs` starts a stand-in Azcipher with a certificate
  from `up`. The explorer request to `https://demo.vault.azcipher.localhost`
  succeeds against the host CA alone. The leaf names
  `*.vault.azcipher.localhost` and the `--tls-name` extra, and the only
  `local-ca.pem` under the host folder is the host's own.
- The same target shows a product missing a required setting is skipped with
  the message while `up` succeeds.
- In the same target the stand-in Azcipher gets `--auth=jwks`,
  `--jwks-url` and `--jwks-issuer`, fetches the host's JWKS, challenges the
  explorer, and accepts the retried token after checking its signature,
  issuer and audience. The log shows exactly one `401` and then one `200`.
  A product registered by hand, not started by `up`, gets its `401`
  passed through, and its request has no `Authorization`.
- Unit tests parse quoted and bare `Bearer` challenges, reject other
  schemes and malformed values, and build the issuer options from an entry.
- Unit tests refuse malformed settings, unknown keys, duplicate values,
  non-local names and names for products without a TLS entry, and show each
  issue replaces the leaf.
- `crates/azuniverse-tls/tests/contracts.rs` shows a leaf lasts only its
  requested lifetime and that zero or more than 30 days is refused.
- Against the released Azcipher 0.3.0 and Azcrate 0.2.0 binaries,
  `crates/azuniverse/tests/up_products.rs` (ignored by default) shows `up`
  starts both. Sign-in stays on: an unsigned token that `--auth basic`
  would accept gets `401`. Without a caller token, the explorer answers
  Azcipher's challenge and lists its secrets over HTTPS with `200`. Azcrate
  answers `/v2/` with `200` from a stub upstream.

## Rollout and rollback

Additive: new `up` options, new public items in `azuniverse-discovery` and
`azuniverse-tls`, and a new folder in the host's data directory. Without the
new options, `up` now starts Azcipher over HTTPS and skips Azcrate with a
message instead of failing. Rollback removes the entries and options; a
leftover `product-tls.d/` folder is harmless and can be deleted.
