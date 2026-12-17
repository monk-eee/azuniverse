# Run the local emulator stack

Start here if you want Storage, Key Vault, Service Bus, and Entra ID on the
same machine. Each emulator runs on its own. You don't need an Azure account,
Docker, or the Azuniverse host. If you just want to see all four working
together, jump to the [end-to-end order example](../examples/local-stack/README.md).

## Get the binaries

Put `azuifer`, `azcipher`, `azbus`, and `azguard` on `PATH`.

- **Azuifer:** use [release v0.5.0](https://github.com/monk-eee/azuifer/releases/tag/v0.5.0)
  or build with `cargo build --locked --bin azuifer` from its checkout.
- **Azcipher:** see [the release and install guide](https://github.com/monk-eee/azcipher/blob/main/docs/releases.md)
  or run `cargo build --locked -p azcipher-server --bin azcipher` from its checkout.
- **Azbus:** build from the [Azbus source](https://github.com/monk-eee/azbus) with
  `cargo build --locked -p azbus --bin azbus`. Use a revision with HTTP/AtomPub
  support for the check below; don't assume an older release includes it.
- **Azguard:** use your installed `azguard` binary. This guide assumes a
  working Azguard build is already available.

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

The checks above use each service on its own. To see them work together, try
the [end-to-end order example](../examples/local-stack/README.md). Azguard
issues the tokens. Azcipher and Azuifer validate them against Azguard's keys
and role assignments. Azbus carries a message between a producer and a
consumer. Everything is driven by a seed file and a short Python script.

Service Bus authenticates with SAS in that example because Azbus can't trust
Azguard's issuer yet. The Event Grid emulator is still planned.

## Optional: add the host

Run `azuniverse serve --in-memory` in another terminal for the
[host admin UI](http://127.0.0.1:10010/ui), or stop the standalone Azbus
process first and run:

```sh
azuniverse up --with azbus --in-memory
```

`up` launches the installed Azbus binary and Azbus registers with the host.
It doesn't pass the standalone example's `--queue orders` flag, so the queue
lookup above applies only to the standalone command. Don't use the UI as a
readiness check for the other three products: it won't list products that
don't register. The host token issuer is not Azguard.

When you're finished, press Ctrl-C in each terminal. Remove the demo vault
directory if you no longer need its local CA.
