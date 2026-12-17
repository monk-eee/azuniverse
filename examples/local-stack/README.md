# End-to-end example: one order, four emulators

This example sends a single order through Entra ID, Key Vault, Storage and
Service Bus, all running locally:

1. **Azguard** issues client-credentials tokens to an `order-worker` app.
2. **Azcipher** checks the Key Vault token against Azguard's keys and role
   assignments, then stores a signing key.
3. **Azuifer** checks the Storage token the same way, then stores the order
   as a blob.
4. **Azbus** queues a message that points at the blob and carries its
   signature.
5. A consumer receives the message, downloads the blob, reads the key from
   Vault, and checks the signature.

Nothing here needs an Azure account or Docker. Every ID, secret, and key is
synthetic. Don't reuse them anywhere else.

| File | What it does |
| --- | --- |
| [azguard.toml](azguard.toml) | Seeds the tenant, the Key Vault and Storage resource apps, the `order-worker` client, and its role assignments |
| [order_flow.py](order_flow.py) | Runs the flow and prints each step. Uses only the Python standard library |

## Before you start

You need Python 3.9 or later, `curl`, and `azguard`, `azcipher`, `azuifer`,
and `azbus` on `PATH`. To get the binaries, see
[Get the binaries](../../docs/local-stack.md#get-the-binaries). The commands
use POSIX shell syntax and run from this directory.

```sh
cd examples/local-stack
mkdir -p state/vault
TENANT_ID=6f1c2a7e-0d5b-4c1e-9a3f-2b8d4e6f7a10
ISSUER_V1="http://127.0.0.1:10050/$TENANT_ID/"
ISSUER_V2="http://127.0.0.1:10050/$TENANT_ID/v2.0"
```

Set those three variables again in each new terminal you open.

## Start the emulators

Start Azguard first, because the other services need its signing keys.

**Terminal 1: Entra ID**

```sh
azguard serve --in-memory --seed azguard.toml
```

**Terminal 2: Key Vault**

Azcipher reads its keys from a file, so save Azguard's JWKS first:

```sh
curl --noproxy 127.0.0.1 --fail --silent --show-error \
  -o state/azguard-jwks.json \
  http://127.0.0.1:10050/azuniverse-demo/discovery/v2.0/keys
azcipher serve --in-memory --location state/vault --tls-generate \
  --auth jwks --authz roles \
  --jwks-file state/azguard-jwks.json \
  --jwks-issuer "$ISSUER_V1" --jwks-issuer "$ISSUER_V2"
```

**Terminal 3: Storage**

Azuifer fetches the keys from Azguard and refreshes them itself:

```sh
azuifer serve --in-memory --oauth jwks \
  --oauth-jwks http://127.0.0.1:10050/azuniverse-demo/discovery/v2.0/keys \
  --oauth-issuer "$ISSUER_V1,$ISSUER_V2" \
  --oauth-audience e406a681-f3d4-42a8-90b6-c2b029497af1
```

**Terminal 4: Service Bus**

```sh
azbus serve --in-memory --queue orders --auth sas
```

## Run it

```sh
python3 order_flow.py
```

You should see something like this:

```text
1. Azguard issues tokens for the order-worker app
  ok  Key Vault: iss=http://127.0.0.1:10050/6f1c.../ aud=cfa8b339-... roles=['Key Vault Secrets Officer']
  ok  Storage: iss=http://127.0.0.1:10050/6f1c.../ aud=e406a681-... roles=['Storage Blob Data Contributor']
2. Azcipher stores the signing key (bearer token, Key Vault RBAC)
  ok  no token: 401, as Key Vault does
  ok  secret 'order-signing-key' written
3. Azuifer stores the order (bearer token, Blob data role)
  ok  blob 'orders/order-2fb94803.json' uploaded
4. Azbus queues a notification (SAS, like the Service Bus emulator)
  ok  message sent to queue 'orders'
5. A consumer picks it up and checks the order
  ok  received message for order-2fb94803
  ok  blob downloaded and its signature verified with the key from Vault

The whole flow worked across all four emulators.
```

If a step fails, the script names the failing request and shows the status
code. Most of the time, one emulator isn't running or Azcipher has stale
keys.

To aim the script at other ports, set `AZGUARD_URL`, `VAULT_URL`,
`VAULT_CA`, `BLOB_URL`, `SERVICEBUS_URL`, `SERVICEBUS_SAS_KEY_NAME`, or
`SERVICEBUS_SAS_KEY`.

## Things worth knowing

- **Azguard's keys change on every restart with `--in-memory`.** Azuifer
  fetches the new keys on its own. Azcipher doesn't, so after restarting
  Azguard, run the `curl` again and restart Azcipher.
- **The audiences are app IDs.** When a seeded resource app matches the
  requested scope, Azguard sets `aud` to that app's client ID. The seed uses
  the public first-party IDs for Key Vault and Storage. Azcipher already
  accepts the Key Vault ID, and Azuifer accepts the Storage ID through
  `--oauth-audience`.
- **Service Bus uses SAS, not an Azguard token.** Today, `azbus serve --auth jwks`
  trusts only Azbus's built-in issuer, and it has no flag to trust another
  one. The script signs its own SAS token with the emulator's default key,
  the same way a real connection string works. Azguard tokens will work with
  Azbus once Azbus supports extra issuers.
- **Bad credentials get turned away.** A malformed token, a Key Vault token
  sent to Storage, or a Service Bus request without a SAS token gets a `401`.

Press Ctrl-C in each terminal when you're done. `rm -rf state` removes the
saved JWKS and Azcipher's local CA.
