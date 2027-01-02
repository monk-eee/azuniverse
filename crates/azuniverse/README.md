# azuniverse

`azuniverse` is the optional local host for the az* emulator family. It runs
shared services and can launch compatible products. Products can also run
standalone. The host token issuer is not the Azguard Entra ID emulator, and
the host doesn't contain product code or Azure service behavior. See the
[local stack guide](../../docs/local-stack.md) and
[ADR-0010](../../docs/adr.d/0010-host-binary.md).

```sh
# Shared services only: admin API and UI, token issuer, local CA, discovery
azuniverse serve

# Launch Azbus from PATH and let it register with the host
azuniverse up --with azbus --in-memory

# Print environment for discovered services and enabled host features
azuniverse env --shell bash

# Export the local CA's public certificate for trust stores
azuniverse ca export --format pem > azuniverse-ca.pem

# List or purge the source-to-local GUID map that seed imports keep
azuniverse --location azuniverse-data id-map list --json
azuniverse --location azuniverse-data id-map purge 0b6f3f9e-8d0c-4b51-9f7e-2c1d4a5b6c7d
azuniverse --location azuniverse-data id-map purge --all
```

With the default `--location`, the host keeps its CA in `azuniverse-data`
under the directory you start it from, shown here as `<run>`. `env` prints
the absolute path, and `ca export` prints the certificate:

<!-- replay -->
```console
$ azuniverse serve &
admin: http://127.0.0.1:10010
admin token file: azuniverse-data[..]admin-token
identity: http://127.0.0.1:10011
ready
$ azuniverse env --shell bash
export SSL_CERT_FILE='<run>/azuniverse-data/ca-cert.pem'
$ azuniverse env --shell dotenv
SSL_CERT_FILE="<run>/azuniverse-data/ca-cert.pem"
$ azuniverse ca export --format pem
-----BEGIN CERTIFICATE-----
...
-----END CERTIFICATE-----
```

`env` also prints variables for registered products and enabled host
features. Here there are none, so it prints only the CA path.

Each command has its own `--help`:

<!-- replay -->
```console
$ azuniverse -h
Local host for the az* emulator family: identity, CA, discovery, clock, UI

Usage: azuniverse [OPTIONS] <COMMAND>

Commands:
  serve   Run the shared services: admin API and UI, token issuer, local CA and discovery
  up      Run the shared services and launch products from PATH under one clock and identity
  env     Print SDK environment variables from a running host
  ca      Manage the local certificate authority
  id-map  List or purge the foreign-GUID map that seed imports keep in `--location`
  help    Print this message or the help of the given subcommand(s)

Options:
...
```

## Ports and defaults

| Listener | Default | Notes |
| --- | --- | --- |
| Admin API and `/ui` | `127.0.0.1:10010` | `--admin-port` (`0` picks a free port) |
| Token issuer | `127.0.0.1:10011` | `--identity-port`, or `--no-identity` |

State lives under `--location` (default `azuniverse-data`), or in a temporary
directory with `--in-memory`. Startup prints `admin: <url>`, the admin token
file path if applicable, `identity: <url>` when enabled, and `ready`.
For non-loopback `--bind` you must disable the issuer and choose
`--admin-bind loopback` or `--admin-bind same` (also available through
`AZUNIVERSE_ADMIN_BIND`).

## Admin API

Only `/healthz` and `/readyz` answer without an admin token. `/status` and
other API calls require `Authorization: Bearer <token>` as well as an allowed
Host and Origin. Prefer supplying a private `--admin-token-file` or
`AZUNIVERSE_ADMIN_TOKEN_FILE` to both server and clients. Otherwise, the host
uses `AZUNIVERSE_ADMIN_TOKEN` if supplied or generates a private `admin-token`
file in its data directory. Workbench prompts for the token and does not
persist it; `azuniverse env` reads it using the same options as `serve`.

`serve` and `up` keep the last 1,000 requests and up to 32 named
checkpoints in memory. Set `--request-capacity` (0–10,000) or
`--checkpoint-capacity` to change those defaults. Zero disables recording
or saving new snapshots. At capacity you can replace a checkpoint by name.

Use `limit` and `offset` on `/requests`, `/checkpoints` and `/ui/api/traces`
to read another page. For example, `/checkpoints?offset=32&limit=32`
returns the next 32 names. Offsets refer to the current list, so new
requests can change which records appear on a page.

| Route | Notes |
| --- | --- |
| `GET /healthz`, `/readyz`, `/status` | Shared runtime endpoints |
| `GET /ui` | Embedded UI, loopback only unless `--ui-allow-remote` |
| `GET /requests` | Redacted log of token-issuer requests |
| `GET /clock`, `POST /clock/set?at=`, `/clock/advance?by=`, `/clock/freeze`, `/clock/resume` | With `--test-clock`; changes are forwarded to [registered products that support them](../../README.md#interoperability) |
| `GET`/`POST /faults`, `DELETE /faults/{id}` | With `--fault-injection`; applies to the token issuer |
| `GET`/`POST /checkpoints`, `POST /checkpoints/{name}/restore` | Host clock and fault rules only |
| `GET /discovery/services`, `POST /discovery/register`, `DELETE /discovery/register/{name}` | Products announce loopback admin URLs |
| `POST /env` | Environment export for `azuniverse env`, loopback only |
| `GET /id-map`, `DELETE /id-map`, `DELETE /id-map/{source}` | Lists or purges the seed-import ID map in `--location`; loopback only ([ADR-0029](../../docs/adr.d/0029-import-report-and-id-map.md)) |

Every `POST` and `DELETE` needs the `x-azuniverse-ui` header. A cross-site
browser page can't send that header without a CORS preflight.

## Identity

The issuer serves OpenID discovery, `/jwks` and `client_credentials` tokens
signed with a P-256 key. The key is persisted under `--location`. Because the
issuer accepts any client, it refuses a non-loopback bind. The
managed-identity endpoint is experimental and runs only with
`--managed-identity`. Its header secret is printed only by `azuniverse env`.

## `up`

`up` finds each `--with` name on `PATH` and starts it as
`<name> serve --shutdown-on-stdin-eof`. It passes `--location <data>/<name>`
inside the host's data folder, with `--in-memory` when the host runs in
memory, the test-clock and fault-injection flags, and
the `AZUNIVERSE_ADMIN_URL` and `AZUNIVERSE_IDENTITY_URL` environment
variables, plus the host admin credential source. Use token-aware product
versions for automatic registration. It never downloads binaries. On Linux, products inherit the host's
CPU allocation rather than the single CPU of an async worker.

`up` can start Azuifer, Azcipher, Azbus, Azguard, Azcrate and [Azforge](../../docs/local-stack.md#optional-local-git-with-azforge).
Run `azuniverse up --with azforge --in-memory` to try the sample Git repositories.
To keep your changes, replace `--in-memory` with `--location <directory>`.

Before opening listeners or creating host data, `up` checks each requested
clock and fault option with `<name> serve <option> --help`. Checks run in
parallel (up to 16 at once) with a 30-second timeout per check. It reports the
product and rejected option rather than silently dropping the control.
Azuifer 0.7.0 accepts `--test-clock` and `--fault-injection` but not a
timestamp. Azforge 0.1.7 accepts neither. To use the controls with Azuifer,
start Azforge separately with `AZUNIVERSE_ADMIN_URL` set to the host URL.

Some products take more options, listed as launch entries in
`azuniverse-discovery`
([ADR-0033](../../docs/adr.d/0033-issue-product-certificates-from-the-host-ca.md)):

| Product | Certificate names | Token issuer | Settings |
| --- | --- | --- | --- |
| `azcipher` | `*.vault.azcipher.localhost`, `*.vault.localhost` | `--auth=jwks`, `--jwks-url`, `--jwks-issuer` | `name-suffix` (optional): passed as `--name-suffix` |
| `azcrate` | none extra | none | `registry` (required): the upstream OCI registry's origin, passed as `--registry` |

- For each product with certificate names, `up` issues a certificate from the
  host's local CA for those names plus `localhost`, `127.0.0.1` and `::1`. It
  lasts 7 days, and each `up` issues a new one. `up` writes it with its key to
  `product-tls.d/` in the host's data folder and passes both with `--tls-cert`
  and `--tls-key`. The CA's key stays in the host's folder. The Workbench
  trusts only that CA, so it can open the product over HTTPS.
- `--product-setting PRODUCT.KEY=VALUE` passes a setting. `up` refuses a key
  the product doesn't take. Without a required setting, `up` skips that
  product with a message and starts the rest.
- `--tls-name PRODUCT=NAME` adds a name to a product's certificate. Use it with
  a custom Azcipher suffix. Only loopback addresses, `localhost` and names
  under `.localhost` are accepted.
- For each product with a token-issuer entry, `up` passes the entry's
  switches, then the host's JWKS URL (`<identity>/jwks`) and token issuer, so
  the product accepts only tokens signed by the host. With `--no-identity`
  there is no host issuer, so `up` passes none of these, says so, and the
  product keeps its own sign-in settings.
- When a product that `up` started answers the explorer with `401` and a
  standard `Bearer` challenge naming a `resource`, `resource_id` or
  `scope`, the explorer sends the request once more with a token from the
  host's issuer for that audience. It does so only on loopback, only when the
  caller sent no token of its own, and only for request bodies up to 1 MiB.
  The token goes only into that upstream request; the host neither logs it
  nor returns it to the browser.

```sh
azuniverse up --with azcipher,azcrate --in-memory \
  --product-setting azcrate.registry=http://127.0.0.1:5000 \
  --product-setting azcipher.name-suffix=dev.localhost \
  --tls-name 'azcipher=*.vault.dev.localhost'
```

Replace `http://127.0.0.1:5000` with your running local registry. Without a
registry, `up` starts the rest and says what Azcrate needs:

<!-- replay -->
```console
$ azuniverse up --with azcrate --in-memory --shutdown-on-stdin-eof
...
azuniverse: product azcrate: skipped; it needs --product-setting azcrate.registry=<value>, the origin of the upstream OCI registry, such as http://127.0.0.1:5000
...
```

You can also launch products independently for the [local stack](../../docs/local-stack.md).
Launching a product doesn't automatically switch its clients to the host issuer
or enroll it in clock fan-out.

If any product exits, `up` stops the others and fails. On shutdown it closes
each product's standard input, waits up to `--shutdown-timeout-secs`, then
kills any product still running.

## Features

`ui` (default) embeds the admin UI. Build with `--no-default-features` to
leave the UI out.

To compare direct and proxied transfers, manually run **Repository checks**
or run `uv run tests/explorer-transfers.py target/release/azuniverse` from
the workspace root after a release build. The loopback fixture alternates
direct and proxied requests for six pairs per direction, with one 1 GiB
transfer or four concurrent 256 MiB transfers per trial. Linux also reports
system CPU use and the host's peak resident memory. This is a diagnostic,
not a throughput threshold.
