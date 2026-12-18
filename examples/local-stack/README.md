# End-to-end example: one order, two modes

This example sends one order through Key Vault, Storage, and Service Bus on your
local machine. Pick the mode that fits what you're doing:

| Mode | Services | Auth | Best for |
| --- | --- | --- | --- |
| **`light`** (default) | Azuifer, Azcipher, Azbus | Local dev Shared Key, Vault `--auth off`, Service Bus SAS | CI pipelines and fast local dev where you don't need an Entra ID server |
| **`azguard`** | Azguard, Azuifer, Azcipher, Azbus | Azguard RS256 Entra ID tokens + RBAC enforced by all three resource emulators | Testing real Entra ID auth, token audiences, and role assignments end-to-end |

Either way, the app flow is the same:

1. Acquire credentials (skipped in `light` mode; RS256 tokens from **Azguard** in `azguard` mode).
2. **Azcipher** stores a signing key as a Key Vault secret.
3. **Azuifer** uploads the order JSON as a block blob.
4. **Azbus** queues a notification pointing at the blob with its HMAC signature.
5. A consumer receives the message, downloads the blob, reads the key from Vault, and verifies the signature.

Nothing here needs an Azure account or Docker. Every ID, secret, and key is
synthetic. Don't reuse them anywhere else.

| File | What it does |
| --- | --- |
| [azguard.toml](azguard.toml) | Seeds the tenant, Key Vault / Storage / Service Bus resource apps, the `order-worker` client, and its role assignments (`azguard` mode only) |
| [order_flow.py](order_flow.py) | Runs the flow in `--mode light` or `--mode azguard`. Uses only the Python standard library |

## Before you start

You need Python 3.9 or later, `curl`, and the emulator binaries on `PATH`
(`azuifer`, `azcipher`, `azbus`, plus `azguard` for `azguard` mode). To get the
binaries, see [Get the binaries](../../docs/local-stack.md#get-the-binaries).
The commands use POSIX shell syntax and run from this directory.

```sh
cd examples/local-stack
mkdir -p state/vault
```

---

## Mode 1: Light mode (CI / fast local dev)

No Azguard process, no JWKS file to manage — just Storage, Key Vault, and
Service Bus with their standard local-emulator auth.

**Terminal 1: Storage**

```sh
azuifer serve --in-memory
```

**Terminal 2: Key Vault**

```sh
azcipher serve --in-memory --location state/vault --tls-generate --auth off
```

**Terminal 3: Service Bus**

```sh
azbus serve --in-memory --queue orders --auth sas
```

**Run it**

```sh
python3 order_flow.py --mode light
```

---

## Mode 2: Azguard mode (full Entra ID + RBAC)

Azguard issues RS256 bearer tokens for `order-worker`, and **all three**
resource emulators verify the signature, issuer, audience, and RBAC role.

Set these variables in each terminal you open:

```sh
TENANT_ID=6f1c2a7e-0d5b-4c1e-9a3f-2b8d4e6f7a10
ISSUER_V1="http://127.0.0.1:10050/$TENANT_ID/"
ISSUER_V2="http://127.0.0.1:10050/$TENANT_ID/v2.0"
```

Start Azguard first, because the other services need its signing keys.

**Terminal 1: Entra ID**

```sh
azguard serve --in-memory --seed azguard.toml
```

Save Azguard's JWKS once for Azcipher and Azbus:

```sh
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  -o state/azguard-jwks.json \
  http://127.0.0.1:10050/azuniverse-demo/discovery/v2.0/keys
```

**Terminal 2: Key Vault**

```sh
azcipher serve --in-memory --location state/vault --tls-generate \
  --auth jwks --authz roles \
  --jwks-file state/azguard-jwks.json \
  --jwks-issuer "$ISSUER_V1" --jwks-issuer "$ISSUER_V2"
```

**Terminal 3: Storage**

Azuifer fetches the keys directly from Azguard and refreshes them itself:

```sh
azuifer serve --in-memory --oauth jwks \
  --oauth-jwks http://127.0.0.1:10050/azuniverse-demo/discovery/v2.0/keys \
  --oauth-issuer "$ISSUER_V1,$ISSUER_V2" \
  --oauth-audience e406a681-f3d4-42a8-90b6-c2b029497af1
```

**Terminal 4: Service Bus**

```sh
azbus serve --in-memory --queue orders \
  --auth jwks --authz roles \
  --jwks-file state/azguard-jwks.json \
  --jwks-issuer "$ISSUER_V1" --jwks-issuer "$ISSUER_V2" \
  --jwks-audience 2b8f5c7a-1d4e-4b3a-9c6f-0a1b2c3d4e5f
```

**Run it**

```sh
python3 order_flow.py --mode azguard
```

You should see something like this:

```text
Mode: azguard
1. Azguard issues RS256 tokens for the order-worker app
  ok  Key Vault: iss=http://127.0.0.1:10050/6f1c.../ aud=cfa8b339-... roles=['Key Vault Secrets Officer']
  ok  Storage: iss=http://127.0.0.1:10050/6f1c.../ aud=e406a681-... roles=['Storage Blob Data Contributor']
  ok  Service Bus: iss=http://127.0.0.1:10050/6f1c.../ aud=2b8f5c7a-... roles=['Azure Service Bus Data Owner']
2. Azcipher stores the signing key
  ok  unauthenticated request rejected with 401
  ok  secret 'order-signing-key' written
3. Azuifer stores the order
  ok  malformed bearer token rejected with 401
  ok  blob 'orders/order-2fb94803.json' uploaded
4. Azbus queues a notification
  ok  unauthenticated request rejected with 401
  ok  message sent to queue 'orders'
5. A consumer picks it up and checks the order
  ok  received message for order-2fb94803
  ok  blob downloaded and its signature verified with the key from Vault

The whole flow worked across all 4 emulators (azguard mode).
```

If a step fails, the script prints the failing request and HTTP status. Most of
the time, an emulator isn't running or Azcipher/Azbus has stale keys from an
earlier Azguard run.

You can also pick the mode via `LOCAL_STACK_MODE=light|azguard`, or override
endpoints with `AZGUARD_URL`, `VAULT_URL`, `VAULT_CA`, `BLOB_URL`,
`BLOB_ACCOUNT`, `BLOB_KEY`, `SERVICEBUS_URL`, `SERVICEBUS_SAS_KEY_NAME`, or
`SERVICEBUS_SAS_KEY`.

## Things worth knowing

- **Azguard's keys rotate on every `--in-memory` restart.** Azuifer refreshes
  from Azguard's URL automatically. Azcipher and Azbus load `--jwks-file` at
  startup, so after restarting Azguard, re-run the `curl` command and restart
  Azcipher and Azbus.
- **Token audiences are app IDs.** When a seeded resource app matches the
  requested scope, Azguard sets `aud` to that app's `client_id`. Key Vault and
  Storage use their public first-party IDs; Service Bus uses a synthetic local
  ID passed via `--jwks-audience`.
- **Bad credentials get rejected.** In `azguard` mode, missing tokens,
  malformed JWTs, or tokens minted for the wrong resource get a `401`, and
  missing RBAC roles get a `403`.

Press Ctrl-C in each terminal when you're done. `rm -rf state` removes the
saved JWKS and Azcipher's local CA.
