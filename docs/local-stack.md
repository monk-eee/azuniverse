# Run the local emulator stack

Start here if you want Storage, Key Vault, Service Bus, and (optionally) Entra
ID on the same machine. Each emulator runs on its own — you don't need an Azure
account, Docker, or the Azuniverse host.

You can run the stack in **two modes**:

- **Light mode (recommended for CI and fast local dev):** Storage (`azuifer`),
  Key Vault (`azcipher`), and Service Bus (`azbus`) using local keys/SAS and no
  identity server.
- **Azguard mode (full Entra ID + RBAC):** adds `azguard` so every resource
  emulator verifies RS256 Entra ID tokens and role assignments.

Jump straight to the [end-to-end order example](../examples/local-stack/README.md)
for copy-paste commands and a runnable script covering both modes.

## Connecting to the host admin API

Use `http://127.0.0.1:10010` or the URL printed by `azuniverse serve` or
`azuniverse up`. The host checks the `Host` header on every admin and
explorer route, even with `--no-ui`. Use a loopback address or `localhost`
and the actual admin port. Browsers must send the same HTTP origin when
they send an `Origin` header. `curl` and product registrations don't need
an Origin. `/healthz` and `/readyz` answer any host name when there is no
Origin and need no token, so container health checks work. All other admin API
calls, including `/status`, need `Authorization: Bearer <admin token>`.
Workbench prompts for the token and keeps it only in memory. The explorer
cannot forward requests to the host's own listeners.

The host prints the path of its private `admin-token` (normally in
`azuniverse-data`) or logs the name of the configured variable. Run
`azuniverse env` with the same `--location` or `--admin-token-file` as
`serve`; for a temporary instance, pass the file reported at startup. For
containers, mount a private secret and set `AZUNIVERSE_ADMIN_TOKEN_FILE`
on the server and its authorized clients. Never put the value in commands,
URLs, image layers or logs. Stop the host before deleting a generated file
to rotate it; an in-memory token changes each time you restart.

For a trusted product container that already has a route to the host,
start the host with `--allow-admin-host host.docker.internal` and set
`AZUNIVERSE_ADMIN_URL=http://host.docker.internal:10010` in that container.
For Podman, use `host.containers.internal` instead. Repeat the flag for
each exact name, without a scheme, port or wildcard. It doesn't change the
bind address or set up networking. `--ui-allow-remote` doesn't disable the
admin checks. A host bound off loopback needs `--no-identity` and an explicit
`--admin-bind same` for remote access (or `--admin-bind loopback` to keep it
private). Use a trusted TLS endpoint or tunnel before sending bearer tokens
between machines. An added name reaches the API, but the `/ui` pages answer it only
with `--ui-allow-remote` as well.

Only opt in to names you control. An allowed name satisfies one of the
admin API's checks; it does not replace the required token. Keep the listener on loopback and don't expose it
to a LAN or to untrusted containers. If a reverse proxy is required, keep
the port unchanged and preserve the original Host and Origin.

## Product host names and admin requests

The loopback examples below need no extra host names. If a custom name
gets `403`, configure the product that receives the request, not just
Azuniverse. Use only exact names you control, without a scheme or port.

- For [Azguard 0.4.1](https://github.com/monk-eee/azguard/blob/v0.4.1/CHANGELOG.md)
  sign-in and token requests, the [Azcrate 0.2.0 registry](https://github.com/monk-eee/azcrate/blob/v0.2.0/README.md),
  [Azuifer 0.7.0](https://github.com/monk-eee/azuifer/blob/v0.7.0/CHANGELOG.md)
  storage requests or [Azbus 0.3.0](https://github.com/monk-eee/azbus/blob/v0.3.0/CHANGELOG.md)
  HTTP and WebSocket requests, add `--allow-host NAME` to the product's command.
- For the admin port of Azguard, Azcrate, Azuifer, Azbus or
  [Azcipher 0.3.0](https://github.com/monk-eee/azcipher/blob/v0.3.0/CHANGELOG.md),
  use `--allow-admin-host NAME` instead. A container listening on a
  non-loopback address already accepts a service name such as `azguard`.
- [Azforge 0.1.7](https://github.com/monk-eee/azforge/blob/v0.1.7/docs/clients.md)
  spells the option for Git and REST requests `--allowed-host NAME`.

Azguard admin POSTs that change state need `Content-Type: application/json`,
even with no body. For example, add `-H 'Content-Type: application/json'`
to a `curl` request that posts to `/admin/keys/rotate`; otherwise it returns
`415`. This does not change the OAuth token endpoint.

Azcrate now returns `405` for registry deletes, including from the
Workbench, unless you explicitly pass `--allow-upstream-deletes`.
Only enable it if you intend to delete data in the backing registry.

## Get the binaries

Put `azuifer`, `azcipher`, and `azbus` on `PATH` (plus `azguard` if you want
Azguard mode).

- **Azuifer:** use the [Azuifer 0.7.0 release](https://github.com/monk-eee/azuifer/releases/tag/v0.7.0)
  or build with `cargo build --locked --bin azuifer` from its checkout.
- **Azcipher:** see the [Azcipher 0.3.0 release and install guide](https://github.com/monk-eee/azcipher/blob/v0.3.0/docs/releases.md)
  or run `cargo build --locked -p azcipher-server --bin azcipher` from its checkout.
- **Azbus:** use the [Azbus 0.3.0 release](https://github.com/monk-eee/azbus/releases/tag/v0.3.0)
  or build with `cargo build --locked -p azbus --bin azbus` from its checkout.
- **Azguard:** use the [Azguard 0.4.1 release](https://github.com/monk-eee/azguard/releases/tag/v0.4.1)
  or build with `cargo build --locked -p azguard --bin azguard` from its checkout.

For source builds, put the resulting binary on `PATH` or substitute its full
path. For the optional host, see the [Azuniverse release guide](releases.md).

## Start the services

Run each command in its own terminal. Use the same working directory for
the Azcipher command and the checks below so `curl` can find its public CA.
The commands use POSIX shell syntax.

| Service | Command | Client endpoint |
| --- | --- | --- |
| Azuifer | `azuifer serve --in-memory` | Blob: `http://127.0.0.1:10000` |
| Azcipher | `mkdir azuniverse-demo-vault && azcipher serve --in-memory --location ./azuniverse-demo-vault --tls-generate --auth off` | Vault: `https://127.0.0.1:10020` |
| Azbus | `azbus serve --in-memory --queue orders` | AMQP: `127.0.0.1:10040`; HTTP/AtomPub: `http://127.0.0.1:10041` |
| Azguard | `azguard serve --in-memory` | OIDC authority: `http://127.0.0.1:10050/contoso.local` |

Use the loopback defaults, synthetic data, and no production credentials.
The vault runs with auth off for this smoke test only. Its generated CA
files still live in `azuniverse-demo-vault`; the vault data is in memory.
If the directory already exists, choose a new one and use it in the checks.

## Check the stack

First, make sure all four admin listeners are ready. If a probe fails, check
the corresponding server terminal before continuing.

```sh
(
  for port in 10005 10021 10042 10051; do
    curl --noproxy 127.0.0.1 --fail --silent --show-error --max-time 5 \
      "http://127.0.0.1:$port/readyz" || { echo "Not ready: $port" >&2; exit 1; }
    printf '\n'
  done
)
```

Then try a Vault write/read, a Service Bus queue lookup, and an Entra OIDC
discovery request. Look for `hello-local`, the `orders` queue, and a
`jwks_uri` on `127.0.0.1:10050`, respectively.

```sh
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  --cacert ./azuniverse-demo-vault/azcipher-ca.pem \
  -H 'Content-Type: application/json' \
  -X PUT --data '{"value":"hello-local"}' \
  'https://127.0.0.1:10020/secrets/greeting?api-version=7.4'
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  --cacert ./azuniverse-demo-vault/azcipher-ca.pem \
  'https://127.0.0.1:10020/secrets/greeting?api-version=7.4'
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  'http://127.0.0.1:10041/orders?api-version=2021-05'
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  'http://127.0.0.1:10050/contoso.local/v2.0/.well-known/openid-configuration'
```

If Windows curl (Schannel) reports that the revocation status is unknown,
add `--ssl-revoke-best-effort` to the two Vault commands. Keep `--cacert`;
don't use `--insecure`.

For a Blob upload/download on its own, follow the
[Azuifer upload/download example](https://github.com/monk-eee/azuifer#2-upload-and-download-a-blob).
For another two-service example, try
[Storage client-side encryption with Azcipher](https://github.com/monk-eee/azcipher/tree/main/examples/storage-cse).

## See them work together

The smoke checks above hit each emulator on its own. To run a real flow across
them in **one command**, use the [end-to-end order example](../examples/local-stack/README.md):

- `python3 examples/local-stack/up.py --mode light --run-example` starts **Azuifer + Azcipher +
  Azbus** using local keys and SAS, runs the order flow, and shuts down cleanly — fast and minimal for CI pipelines.
- `python3 examples/local-stack/up.py --mode azguard --run-example` adds **Azguard** so Azcipher,
  Azuifer, and Azbus all auto-refresh Azguard's live JWKS URL and enforce RS256 Entra ID tokens and RBAC roles.
- Append `--with-ui` to either command to also start `azuniverse serve --in-memory --no-identity` and register the running emulators into the [Workbench UI](http://127.0.0.1:10010/ui).
- Add `--with-azforge --with-ui` to browse [Azforge's sample repositories](#optional-local-git-with-azforge) alongside the order example.
- Append `--with-azcrate` (with `--azcrate-registry <origin>`, default `http://127.0.0.1:5000`) to include [Azcrate v0.2.0](https://github.com/monk-eee/azcrate/tree/v0.2.0). In `azguard` mode the launcher sets `--jwks-url`; with `--with-ui` it registers Azcrate in the Workbench Registry Explorer.

The Event Grid emulator is still planned.

## Optional local Git with Azforge

Azforge lets you test a build or script that uses GitHub or Azure Repos
without an account. Push a commit with Git, then look at it in Azuniverse.

If you can't run downloaded programs on your PC, [use Compose](#run-git-explorer-in-containers).
To run natively, put Git and [Azforge v0.1.7](https://github.com/monk-eee/azforge/releases/tag/v0.1.7)
on your `PATH`. Use Git for Windows 2.48.1 or newer and a local NTFS drive
on Windows, Git 2.34.1 or newer on Linux, or Git 2.39.5 or newer on macOS.
Then run:

```sh
azuniverse up --with azforge --in-memory
```

Open [Git Explorer](http://127.0.0.1:10010/ui/#azforge) and pick `octo/docs`
or `acme/site/docs`. Choose **Copy clone URL** to get the address for Git.
See [Connecting a client](https://github.com/monk-eee/azforge/blob/v0.1.7/docs/clients.md)
for the sample logins. They're the same for everyone, so keep the server on
`127.0.0.1` and don't use real code or credentials.

Stopping the server discards your changes. To keep them, replace `--in-memory`
with `--location ./git-demo`. Start with an empty directory, not a checkout.

### If Azforge is already running

Start `azuniverse serve --in-memory` and choose **Discover Local** in
**Fleet Overview**. By default, Git and the APIs use port `10070` and the
admin service uses `10071`. For other ports, set `AZUNIVERSE_ADMIN_URL`
to the admin URL Azuniverse prints before you start `azforge serve`.

### Connecting your own service

You can set `azforge serve` options with `AZFORGE_*` environment variables.
For example, `--admin-port` overrides `AZFORGE_ADMIN_PORT`.

- **Different clone addresses:** Set `AZFORGE_GITHUB_PUBLIC_URL` and
  `AZFORGE_AZURE_PUBLIC_URL` to the addresses your client uses. Both default
  to `AZFORGE_PUBLIC_URL` or, if unset, the local Git address.
- **Signed Azure tokens:** To use a local issuer such as Azguard instead of
  the sample Azure logins, set `--azure-issuer` and `--azure-jwks`. Give at
  least one test identity access with `--azure-member`. A valid token alone
  doesn't grant access. The example launcher doesn't set this up for you.

Use Git for writes. Azforge doesn't
support `az devops`, `az repos`, pull requests, commit statuses or REST
repository writes.

### Run Git Explorer in containers

In [examples/git-explorer](../examples/git-explorer/README.md), run `docker compose up` or `podman compose up`.
Open [Git Explorer](http://127.0.0.1:10010/ui/#azforge). Your repositories survive restarts.
If you use [Azforge's FSTOP provider pack](https://github.com/monk-eee/azforge/blob/v0.1.7/fstop/README.md),
put Azuniverse, Azforge and the proxy in one `loopbackGroup` under
`loopbackGroups:` in `slice.yaml`. Publish only the UI and Git ports.
The [Git Explorer example](../examples/git-explorer/README.md) tests Compose,
not the FSTOP provider pack.

## Optional Azure Redis with Azredit

[Azredit](https://github.com/monk-eee/azredit) behaves like Azure's Redis
services, including Microsoft Entra sign-in with tokens from Azguard. Its
`amr-` image emulates Azure Managed Redis on TLS port `10000`; its plain image
emulates Azure Cache for Redis on TLS port `6380`
([which one?](https://github.com/monk-eee/azredit#which-one)). It runs only in a
Linux container and doesn't register with the host. Run the Azguard and Azredit
containers on one network as in
[Azredit's guide](https://github.com/monk-eee/azredit#run-it-with-azguard), then
sign in with a token for `https://redis.azure.com/.default` as the password.

## Optional: add the host

Run `azuniverse serve --in-memory` in another terminal for the
[host admin UI](http://127.0.0.1:10010/ui), or stop the standalone Azbus
process first and run:

```sh
azuniverse up --with azbus --in-memory
```

`up` launches the installed Azbus binary and Azbus registers with the host.
It doesn't pass the standalone example's `--queue orders` flag, so the queue
lookup above applies only to the standalone command. For the other products,
set `AZUNIVERSE_ADMIN_URL` to the running host's admin URL before starting
them, or use **Discover Local** for products already running on their default
ports. The host token issuer is not Azguard.

When you're finished, press Ctrl-C in each terminal. Remove the demo vault
directory if you no longer need its local CA.
