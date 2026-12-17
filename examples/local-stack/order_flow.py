#!/usr/bin/env python3
"""Walk one order through the local emulator stack in light or Azguard mode.

Modes:
  --mode light    3 services (Azuifer, Azcipher, Azbus) using local keys/SAS.
                  Fast and minimal — good for CI and quick local checks.
  --mode azguard  4 services (Azguard + Azuifer, Azcipher, Azbus) using RS256
                  Entra ID bearer tokens and RBAC across every resource service.

Start the services for your chosen mode (see README.md), then run:

    python3 order_flow.py --mode light
    python3 order_flow.py --mode azguard

Standard library only. Every value used here is synthetic and local.
"""

from __future__ import annotations

import argparse
import base64
import email.utils
import hashlib
import hmac
import json
import os
import secrets
import ssl
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent

TENANT = "azuniverse-demo"
CLIENT_ID = "0e7d4c2a-5b1f-4a8e-9c3d-1f2a3b4c5d6e"
CLIENT_SECRET = "local-demo-secret-not-for-prod"

AZGUARD = os.environ.get("AZGUARD_URL", "http://127.0.0.1:10050")
VAULT = os.environ.get("VAULT_URL", "https://127.0.0.1:10020")
VAULT_CA = Path(os.environ.get("VAULT_CA", HERE / "state" / "vault" / "azcipher-ca.pem"))
BLOB_ACCOUNT = os.environ.get("BLOB_ACCOUNT", "devstoreaccount1")
BLOB = os.environ.get("BLOB_URL", f"http://127.0.0.1:10000/{BLOB_ACCOUNT}")
# Public well-known Azurite/Azuifer local development account key (light mode only).
BLOB_KEY = os.environ.get(
    "BLOB_KEY",
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==",
)
BUS = os.environ.get("SERVICEBUS_URL", "http://127.0.0.1:10041")
SAS_KEY_NAME = os.environ.get("SERVICEBUS_SAS_KEY_NAME", "RootManageSharedAccessKey")
SAS_KEY = os.environ.get("SERVICEBUS_SAS_KEY", "SAS_KEY_VALUE")

SECRET_NAME = "order-signing-key"
CONTAINER = "orders"
QUEUE = "orders"
STORAGE_VERSION = "2021-08-06"


class StepFailed(Exception):
    pass


def call(
    method: str,
    url: str,
    *,
    headers: dict[str, str] | None = None,
    body: bytes | None = None,
    context: ssl.SSLContext | None = None,
    ok: tuple[int, ...] = (200, 201),
) -> tuple[int, bytes]:
    request = urllib.request.Request(url, data=body, method=method, headers=headers or {})
    # Loopback only: never route these requests through a proxy.
    handlers: list[urllib.request.BaseHandler] = [urllib.request.ProxyHandler({})]
    if context is not None:
        handlers.append(urllib.request.HTTPSHandler(context=context))
    opener = urllib.request.build_opener(*handlers)
    try:
        with opener.open(request, timeout=10) as response:
            status, payload = response.status, response.read()
    except urllib.error.HTTPError as error:
        status, payload = error.code, error.read()
    except urllib.error.URLError as error:
        raise StepFailed(f"{method} {url}: {error.reason}. Is the emulator running?") from None
    if status not in ok:
        detail = payload.decode("utf-8", "replace")[:300]
        raise StepFailed(f"{method} {url} returned {status}: {detail}")
    return status, payload


def token_for(resource: str) -> str:
    form = urllib.parse.urlencode(
        {
            "grant_type": "client_credentials",
            "client_id": CLIENT_ID,
            "client_secret": CLIENT_SECRET,
            "scope": f"{resource}/.default",
        }
    ).encode()
    _, payload = call(
        "POST",
        f"{AZGUARD}/{TENANT}/oauth2/v2.0/token",
        headers={"Content-Type": "application/x-www-form-urlencoded"},
        body=form,
    )
    return json.loads(payload)["access_token"]


def claims(token: str) -> dict:
    segment = token.split(".")[1]
    return json.loads(base64.urlsafe_b64decode(segment + "=" * (-len(segment) % 4)))


def storage_shared_key_headers(
    method: str,
    url: str,
    extra: dict[str, str] | None = None,
    body: bytes | None = None,
) -> dict[str, str]:
    headers = {
        "x-ms-date": email.utils.formatdate(usegmt=True),
        "x-ms-version": STORAGE_VERSION,
        **(extra or {}),
    }
    lower = {k.lower(): v for k, v in headers.items()}
    length = str(len(body)) if body else ""
    if length:
        headers["Content-Length"] = length
        lower["content-length"] = length
    canonical_headers = "".join(
        f"{k}:{v}\n" for k, v in sorted(lower.items()) if k.startswith("x-ms-")
    )
    parsed = urllib.parse.urlsplit(url)
    query_pairs: dict[str, list[str]] = {}
    for k, v in urllib.parse.parse_qsl(parsed.query, keep_blank_values=True):
        query_pairs.setdefault(k.lower(), []).append(v)
    canonical_resource = f"/{BLOB_ACCOUNT}{parsed.path}" + "".join(
        f"\n{k}:{','.join(sorted(vs))}" for k, vs in sorted(query_pairs.items())
    )
    string_to_sign = (
        "\n".join(
            [
                method,
                lower.get("content-encoding", ""),
                lower.get("content-language", ""),
                length,
                lower.get("content-md5", ""),
                lower.get("content-type", ""),
                "",  # Date omitted when x-ms-date is sent
                lower.get("if-modified-since", ""),
                lower.get("if-match", ""),
                lower.get("if-none-match", ""),
                lower.get("if-unmodified-since", ""),
                lower.get("range", ""),
            ]
        )
        + f"\n{canonical_headers}{canonical_resource}"
    )
    key = base64.b64decode(BLOB_KEY)
    signature = base64.b64encode(
        hmac.new(key, string_to_sign.encode("utf-8"), hashlib.sha256).digest()
    ).decode("ascii")
    headers["Authorization"] = f"SharedKey {BLOB_ACCOUNT}:{signature}"
    return headers


def servicebus_sas(resource: str, ttl: int = 300) -> str:
    expiry = int(time.time()) + ttl
    encoded = urllib.parse.quote(resource, safe="")
    digest = hmac.new(SAS_KEY.encode(), f"{encoded}\n{expiry}".encode(), hashlib.sha256).digest()
    signature = urllib.parse.quote(base64.b64encode(digest).decode(), safe="")
    skn = urllib.parse.quote(SAS_KEY_NAME, safe="")
    return f"SharedAccessSignature sr={encoded}&sig={signature}&se={expiry}&skn={skn}"


def sign(key: str, body: bytes) -> str:
    return hmac.new(key.encode(), body, hashlib.sha256).hexdigest()


def step(text: str) -> None:
    print(f"  ok  {text}")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run the end-to-end order flow in light (CI) or azguard (Entra ID) mode."
    )
    parser.add_argument(
        "--mode",
        choices=("light", "azguard"),
        default=os.environ.get("LOCAL_STACK_MODE", "light"),
        help="light: 3 services with local keys/SAS (default, good for CI); "
        "azguard: 4 services with Azguard RS256 bearer tokens and RBAC.",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    azguard_mode = args.mode == "azguard"
    print(f"Mode: {args.mode}")

    if not VAULT_CA.is_file():
        raise StepFailed(f"Vault CA not found at {VAULT_CA}. Set VAULT_CA or start Azcipher first.")
    vault_tls = ssl.create_default_context(cafile=str(VAULT_CA))

    vault_headers: dict[str, str] = {"Content-Type": "application/json"}
    storage_token: str | None = None
    bus_token: str | None = None

    if azguard_mode:
        print("1. Azguard issues RS256 tokens for the order-worker app")
        vault_token = token_for("https://vault.azure.net")
        storage_token = token_for("https://storage.azure.com")
        bus_token = token_for("https://servicebus.azure.net")
        for name, token in (
            ("Key Vault", vault_token),
            ("Storage", storage_token),
            ("Service Bus", bus_token),
        ):
            c = claims(token)
            step(f"{name}: iss={c['iss']} aud={c['aud']} roles={c.get('roles', [])}")
        vault_headers["Authorization"] = f"Bearer {vault_token}"
    else:
        print("1. Light mode (no Azguard; using local keys and SAS)")
        step("skipping Entra ID token acquisition")

    secret_url = f"{VAULT}/secrets/{SECRET_NAME}?api-version=7.4"
    print("2. Azcipher stores the signing key")
    if azguard_mode:
        call("GET", secret_url, ok=(401,), context=vault_tls)
        step("unauthenticated request rejected with 401")
    signing_key = secrets.token_hex(32)
    call(
        "PUT",
        secret_url,
        headers=vault_headers,
        body=json.dumps({"value": signing_key}).encode(),
        context=vault_tls,
    )
    step(f"secret '{SECRET_NAME}' written")

    def blob_headers(
        method: str, url: str, extra: dict[str, str] | None = None, body: bytes | None = None
    ) -> dict[str, str]:
        if storage_token is not None:
            return {
                "Authorization": f"Bearer {storage_token}",
                "x-ms-version": STORAGE_VERSION,
                **(extra or {}),
            }
        return storage_shared_key_headers(method, url, extra, body)

    print("3. Azuifer stores the order")
    container_url = f"{BLOB}/{CONTAINER}?restype=container"
    if azguard_mode:
        call(
            "PUT",
            container_url,
            headers={"Authorization": "Bearer not.a.jwt", "x-ms-version": STORAGE_VERSION},
            ok=(401,),
        )
        step("malformed bearer token rejected with 401")
    call("PUT", container_url, headers=blob_headers("PUT", container_url), ok=(201, 409))
    order_id = f"order-{secrets.token_hex(4)}"
    order = json.dumps({"id": order_id, "item": "rubber duck", "quantity": 3}).encode()
    blob_url = f"{BLOB}/{CONTAINER}/{order_id}.json"
    call(
        "PUT",
        blob_url,
        headers=blob_headers(
            "PUT",
            blob_url,
            {"x-ms-blob-type": "BlockBlob", "Content-Type": "application/json"},
            order,
        ),
        body=order,
    )
    step(f"blob '{CONTAINER}/{order_id}.json' uploaded")

    queue_url = f"{BUS}/{QUEUE}"

    def bus_auth() -> str:
        if bus_token is not None:
            return f"Bearer {bus_token}"
        return servicebus_sas(queue_url)

    print("4. Azbus queues a notification")
    if azguard_mode:
        call("POST", f"{queue_url}/messages", body=b"{}", ok=(401,))
        step("unauthenticated request rejected with 401")
    message = json.dumps(
        {"order_id": order_id, "blob": blob_url, "signature": sign(signing_key, order)}
    )
    call(
        "POST",
        f"{queue_url}/messages",
        headers={"Authorization": bus_auth(), "Content-Type": "application/json"},
        body=message.encode(),
    )
    step(f"message sent to queue '{QUEUE}'")

    print("5. A consumer picks it up and checks the order")
    status, payload = call(
        "DELETE",
        f"{queue_url}/messages/head",
        headers={"Authorization": bus_auth()},
        ok=(200, 204),
    )
    if status == 204:
        raise StepFailed("queue was empty")
    received = json.loads(payload)
    step(f"received message for {received['order_id']}")
    _, stored = call("GET", received["blob"], headers=blob_headers("GET", received["blob"]))
    _, secret = call("GET", secret_url, headers=vault_headers, context=vault_tls)
    key = json.loads(secret)["value"]
    if not hmac.compare_digest(sign(key, stored), received["signature"]):
        raise StepFailed("order signature does not match the blob")
    step("blob downloaded and its signature verified with the key from Vault")

    service_count = 4 if azguard_mode else 3
    print(f"\nThe whole flow worked across all {service_count} emulators ({args.mode} mode).")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except StepFailed as failure:
        print(f"\nFAILED: {failure}", file=sys.stderr)
        sys.exit(1)
