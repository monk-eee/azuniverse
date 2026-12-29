# Run the Workbench beside product containers

The image contains the Azuniverse host and its browser explorer, not the
emulators. `azuniverse up` cannot launch products that aren't installed.
Run each product as a separate container sharing the host's network
namespace, not just the same bridge. This lets them register and lets the
explorer reach their loopback addresses without opening the admin API.

**Publish only on `127.0.0.1`.** Don't use `-P`, a bare `-p 10010:18010`,
host networking or a shared network with untrusted containers. Use synthetic
data only. The Workbench asks for its admin token on first use and after
reload. Host and Origin checks still apply.

Use a published image digest, not a moving tag. Before the first image
release, load the `image-candidate` from a [manual preview](releases.md)
with `skopeo copy oci-archive:azuniverse.oci.tar docker-daemon:azuniverse-proof-host:preview`
and set `WORKBENCH_IMAGE=azuniverse-proof-host:preview` instead.

```sh
docker run --rm --read-only --tmpfs /tmp:size=16m,mode=1777 --cap-drop ALL \
  -p 127.0.0.1:10010:18010 "$WORKBENCH_IMAGE"
```

Open [the Workbench](http://127.0.0.1:10010/ui/). The default command
disables the issuer and uses a disposable directory on `/tmp` for the
local CA. The root filesystem can remain read-only. Neither the admin
socket at `127.0.0.1:10010` **inside** the namespace nor any product
admin port needs to be published.

For a one-off run, use the generated token file named in the startup log
from an authorized shell inside the container. For scripted use, mount a
private token file readable by the image's UID (`65534`) and set
`AZUNIVERSE_ADMIN_TOKEN_FILE` to its container path. Do not copy the token to
logs or into the image. Use loopback (or HTTPS) for browser downloads so the
browser can stream with an authenticated service worker.

## Compose

Set `WORKBENCH_IMAGE`, `AZFORGE_IMAGE` and `AZUIFER_IMAGE` to the verified
images for your platform, for example `ghcr.io/monk-eee/azuniverse@sha256:<digest>`
for the host once published. For a 0.4.0 host use product images that have
adopted the authenticated registration contract. Set `WORKBENCH_TOKEN_FILE`
to a private host file containing a new random token (for example
`openssl rand -hex 32`, redirected into a file created with `umask 077`).
Grant read access only to the containers' service accounts.
Use the same synthetic, base64-encoded
`AZUIFER_ACCOUNT_KEY` for Azuifer and the host. For a disposable run,
`export AZUIFER_ACCOUNT_KEY="$(openssl rand -base64 32)"`. Don't put a real
account key in this stack. Save the following as `compose.yaml` and run
`docker compose up`. This example keeps all product data disposable.
It uses Compose's ordinary bridge so Docker can publish the loopback
ports. That bridge permits outbound traffic; don't attach other containers.
The explicit health check also works when a runtime drops image health
metadata during OCI import.

```yaml
services:
  workbench:
    image: ${WORKBENCH_IMAGE:?set WORKBENCH_IMAGE}
    read_only: true
    tmpfs: ["/tmp:size=16m,mode=1777"]
    cap_drop: [ALL]
    ports: ["127.0.0.1:10010:18010", "127.0.0.1:10070:10070"]
    environment:
      AZUIFER_ACCOUNT_KEY: ${AZUIFER_ACCOUNT_KEY:?use a synthetic key}
      AZUNIVERSE_ADMIN_TOKEN_FILE: /run/secrets/workbench-admin
    secrets: [workbench-admin]
    healthcheck:
      test: ["CMD", "/usr/local/bin/workbench-ready"]
      interval: 5s
      timeout: 3s
      start_period: 10s
      retries: 3
  git:
    image: ${AZFORGE_IMAGE:?set AZFORGE_IMAGE}
    network_mode: service:workbench
    depends_on:
      workbench: {condition: service_healthy}
    environment:
      AZUNIVERSE_ADMIN_URL: http://127.0.0.1:10010
      AZUNIVERSE_ADMIN_TOKEN_FILE: /run/secrets/workbench-admin
    secrets: [workbench-admin]
    command: ["serve", "--bind", "0.0.0.0"]
  storage:
    image: ${AZUIFER_IMAGE:?set AZUIFER_IMAGE}
    network_mode: service:workbench
    depends_on:
      workbench: {condition: service_healthy}
    environment:
      AZUNIVERSE_ADMIN_URL: http://127.0.0.1:10010
      AZUNIVERSE_ADMIN_TOKEN_FILE: /run/secrets/workbench-admin
      AZUIFER_ACCOUNT_KEY: ${AZUIFER_ACCOUNT_KEY:?use a synthetic key}
    secrets: [workbench-admin]
    command: ["serve", "--in-memory"]
secrets:
  workbench-admin:
    file: ${WORKBENCH_TOKEN_FILE:?set WORKBENCH_TOKEN_FILE}
```

Open **Git** or **Storage** in the Workbench. If a product doesn't
register, use the Fleet discovery button. Stop the stack with
`docker compose down`. The optional Git port is for clients on the host.
Omit its mapping if only the explorer needs access.

## Why there are two sockets

Publishing a container port forwards to the container interface, not
its loopback socket. The image runs `azuniverse serve --in-memory
--no-identity --workbench-listen 0.0.0.0:18010`. Only the Workbench and
its screen APIs are reachable there. The listener requires a loopback
Host and, when present, a matching HTTP Origin. All screen APIs require a
bearer token and writes still need `x-azuniverse-ui`. Registration and `/env`
stay private. Don't replace this
with `--bind 0.0.0.0 --ui-allow-remote`. Native defaults are unchanged.
See [ADR-0015](adr.d/0015-workbench-container.md).
