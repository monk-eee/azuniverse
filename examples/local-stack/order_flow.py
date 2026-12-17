#!/usr/bin/env python3
"""Walk one order through Azguard, Azcipher, Azuifer and Azbus.

Start the four emulators as described in README.md, then run:

    python3 order_flow.py

Standard library only. Every value used here is synthetic and local.
"""

from __future__ import annotations

import base64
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
BLOB = os.environ.get("BLOB_URL", "http://127.0.0.1:10000/devstoreaccount1")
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


def main() -> int:
    if not VAULT_CA.is_file():
        raise StepFailed(f"Vault CA not found at {VAULT_CA}. Set VAULT_CA or start Azcipher first.")
    vault_tls = ssl.create_default_context(cafile=str(VAULT_CA))

    print("1. Azguard issues tokens for the order-worker app")
    vault_token = token_for("https://vault.azure.net")
    storage_token = token_for("https://storage.azure.com")
    for name, token in (("Key Vault", vault_token), ("Storage", storage_token)):
        c = claims(token)
        step(f"{name}: iss={c['iss']} aud={c['aud']} roles={c.get('roles', [])}")

    print("2. Azcipher stores the signing key (bearer token, Key Vault RBAC)")
    vault_auth = {"Authorization": f"Bearer {vault_token}", "Content-Type": "application/json"}
    secret_url = f"{VAULT}/secrets/{SECRET_NAME}?api-version=7.4"
    call("GET", secret_url, ok=(401,), context=vault_tls)
    step("no token: 401, as Key Vault does")
    signing_key = secrets.token_hex(32)
    call("PUT", secret_url, headers=vault_auth, body=json.dumps({"value": signing_key}).encode(), context=vault_tls)
    step(f"secret '{SECRET_NAME}' written")

    print("3. Azuifer stores the order (bearer token, Blob data role)")
    storage_auth = {"Authorization": f"Bearer {storage_token}", "x-ms-version": STORAGE_VERSION}
    call("PUT", f"{BLOB}/{CONTAINER}?restype=container", headers=storage_auth, ok=(201, 409))
    order_id = f"order-{secrets.token_hex(4)}"
    order = json.dumps({"id": order_id, "item": "rubber duck", "quantity": 3}).encode()
    blob_url = f"{BLOB}/{CONTAINER}/{order_id}.json"
    call(
        "PUT",
        blob_url,
        headers={**storage_auth, "x-ms-blob-type": "BlockBlob", "Content-Type": "application/json"},
        body=order,
    )
    step(f"blob '{CONTAINER}/{order_id}.json' uploaded")

    print("4. Azbus queues a notification (SAS, like the Service Bus emulator)")
    queue_url = f"{BUS}/{QUEUE}"
    message = json.dumps({"order_id": order_id, "blob": blob_url, "signature": sign(signing_key, order)})
    call(
        "POST",
        f"{queue_url}/messages",
        headers={"Authorization": servicebus_sas(queue_url), "Content-Type": "application/json"},
        body=message.encode(),
    )
    step(f"message sent to queue '{QUEUE}'")

    print("5. A consumer picks it up and checks the order")
    status, payload = call(
        "DELETE",
        f"{queue_url}/messages/head",
        headers={"Authorization": servicebus_sas(queue_url)},
        ok=(200, 204),
    )
    if status == 204:
        raise StepFailed("queue was empty")
    received = json.loads(payload)
    step(f"received message for {received['order_id']}")
    _, stored = call("GET", received["blob"], headers=storage_auth)
    _, secret = call("GET", secret_url, headers=vault_auth, context=vault_tls)
    key = json.loads(secret)["value"]
    if not hmac.compare_digest(sign(key, stored), received["signature"]):
        raise StepFailed("order signature does not match the blob")
    step("blob downloaded and its signature verified with the key from Vault")

    print("\nThe whole flow worked across all four emulators.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except StepFailed as failure:
        print(f"\nFAILED: {failure}", file=sys.stderr)
        sys.exit(1)
