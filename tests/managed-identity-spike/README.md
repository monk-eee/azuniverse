# Managed-Identity 5-SDK Spike

Acceptance spike for [specification §5.3](../../docs/specs/azuniverse.md#53-managed-identity-endpoint-spike-first) and [ADR-0007](../../docs/adr.d/0007-identity-crate.md#verification-criteria).

## Purpose

Verify whether the five official Azure Identity SDKs (.NET, Python, JavaScript, Java, and Go) acquire a token from `azuniverse`'s local App Service-style managed-identity endpoint using **environment variables only** (`IDENTITY_ENDPOINT` and `IDENTITY_HEADER`) and unmodified `DefaultAzureCredential` construction:

- **No hardcoded credentials or secrets.** `run_spike.py` starts `azuniverse serve --in-memory --managed-identity --admin-port 0 --identity-port 0` and reads `IDENTITY_ENDPOINT` and `IDENTITY_HEADER` from `POST /env`.
- **No silent fallback to host credentials.** `run_spike.py` scrubs host Azure/CLI/VSCode/cloud auth environment variables (`AZURE_*`, `MSI_*`, `IMDS_*`, `VSCODE_*`, proxies, etc.) and isolates `HOME`/`USERPROFILE`/`APPDATA`/`LOCALAPPDATA` to an empty temporary directory.
- **No code-level workarounds.** Each probe calls `DefaultAzureCredential` with zero custom options and requests `https://storage.azure.com/.default`. If an SDK refuses or requires an additional environment variable, record the observed behavior rather than patching around it.
- **No raw secrets in output.** Probes emit only a SHA-256 token digest, decoded JWT header/claims, and `expires_on`. Both the probes and `run_spike.py` redact `IDENTITY_HEADER` and compact JWT strings from diagnostics.

## What Each Probe Verifies

For each SDK (`dotnet`, `python`, `js`, `java`, `go`), `run_spike.py` asserts:

1. The probe exits `0` and returns sanitized JSON with `ok: true` and a 64-character SHA-256 `token_sha256`.
2. JWT `header.alg == "ES256"` and `header.kid` matches the running `azuniverse` instance's `GET /jwks`.
3. JWT `claims.iss` matches `issuer` from `GET /azuniverse/v2.0/.well-known/openid-configuration`, `claims.tid == "azuniverse"`, `claims.aud` matches the requested resource (`https://storage.azure.com`), and `claims.exp > now`.
4. `azuniverse`'s `GET /requests?service=identity` audit log records an HTTP `200` `GET /metadata/identity/oauth2/token` request.

## Running Locally

Build the `azuniverse` binary first:

```sh
cargo build --locked --bin azuniverse
```

Run offline driver unit tests:

```sh
python -m unittest discover -s tests/managed-identity-spike -p "test_*.py"
```

Prepare and run any SDK probe (dependencies and build artifacts are staged under `--work-dir` / `--venv` outside the repository):

```sh
python tests/managed-identity-spike/run_spike.py --sdk python --work-dir /tmp/mi-spike --venv /tmp/mi-spike-venv --prepare-only
python tests/managed-identity-spike/run_spike.py --sdk python --work-dir /tmp/mi-spike --venv /tmp/mi-spike-venv
```

Substitute `--sdk` with `dotnet`, `python`, `js`, `java`, or `go`. Pass `--azuniverse <path>` if the binary is not in `$CARGO_TARGET_DIR/debug/`, `target/debug/`, or `PATH`.

## CI

[`.github/workflows/managed-identity-spike.yml`](../../.github/workflows/managed-identity-spike.yml) builds `azuniverse` once and runs all five SDKs in parallel with `fail-fast: false` so every SDK's real outcome is observed in a single run.
