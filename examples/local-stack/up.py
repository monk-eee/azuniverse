#!/usr/bin/env python3
"""Start, verify, and tear down the local emulator stack with one command.

Modes:
  --mode light    Starts Azuifer, Azcipher, and Azbus (local keys/SAS — fast for CI).
  --mode azguard  Starts Azguard + Azuifer, Azcipher, and Azbus wired via live
                  --jwks-url auto-refresh and RBAC across every resource service.

Examples:
  python3 up.py --mode light --run-example
  python3 up.py --mode azguard --run-example
  python3 up.py --mode azguard --with-ui        # adds Workbench UI at http://127.0.0.1:10010/ui
  python3 up.py --mode azguard --with-ui --with-azcrate  # adds Container Registry
  python3 up.py --mode light --with-ui --with-azforge    # adds Git Explorer
  python3 up.py --mode azguard                  # stays running until Ctrl-C

Standard library only; works identically on Linux, macOS, and Windows.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import secrets
import subprocess
import sys
import time
from typing import Any
from urllib.error import URLError
import urllib.request

HERE = Path(__file__).resolve().parent

TENANT_ID = "6f1c2a7e-0d5b-4c1e-9a3f-2b8d4e6f7a10"
ISSUER_V1 = f"http://127.0.0.1:10050/{TENANT_ID}/"
ISSUER_V2 = f"http://127.0.0.1:10050/{TENANT_ID}/v2.0"
JWKS_URL = "http://127.0.0.1:10050/azuniverse-demo/discovery/v2.0/keys"
# A Storage token's `aud` is the resource URI or the app ID, depending on the Azguard release.
STORAGE_AUDIENCES = "https://storage.azure.com,e406a681-f3d4-42a8-90b6-c2b029497af1"
SERVICEBUS_AUDIENCE = "2b8f5c7a-1d4e-4b3a-9c6f-0a1b2c3d4e5f"
REGISTRY_AUDIENCE = "8a3e1c9d-4b2f-4e7a-9c5d-1f3a6b8c9d0e"
DEFAULT_AZCRATE_REGISTRY = "http://127.0.0.1:5000"

ADMIN_PORTS = {
    "azuniverse": 10010,
    "azguard": 10051,
    "azuifer": 10005,
    "azcipher": 10021,
    "azbus": 10042,
    "azcrate": 10061,
    "azforge": 10071,
}

SERVICE_ENDPOINTS: dict[str, list[dict[str, Any]]] = {
    "azuifer": [
        {"name": "blob", "url": "http://127.0.0.1:10000", "port": 10000},
        {"name": "queue", "url": "http://127.0.0.1:10001", "port": 10001},
        {"name": "table", "url": "http://127.0.0.1:10002", "port": 10002},
        {"name": "dfs", "url": "http://127.0.0.1:10003", "port": 10003},
        {"name": "files", "url": "http://127.0.0.1:10004", "port": 10004},
    ],
    "azcipher": [
        {"name": "vault", "url": "https://127.0.0.1:10020", "port": 10020},
    ],
    "azbus": [
        {"name": "servicebus-http", "url": "http://127.0.0.1:10041", "port": 10041},
    ],
    "azguard": [
        {"name": "oidc", "url": "http://127.0.0.1:10050", "port": 10050},
    ],
    "azcrate": [
        {"name": "registry", "url": "https://127.0.0.1:10060", "port": 10060},
    ],
    "azforge": [
        {"name": "git", "url": "http://127.0.0.1:10070", "port": 10070},
    ],
}


class LauncherError(Exception):
    pass


def find_binary(name: str, bin_dirs: list[Path]) -> Path:
    """Resolves an emulator executable from <NAME>_BIN, --bin-dir, or PATH."""
    env_key = f"{name.upper()}_BIN"
    env_val = os.environ.get(env_key, "").strip()
    if env_val:
        candidate = Path(env_val)
        if candidate.is_file():
            return candidate
        raise LauncherError(f"{env_key}={env_val} does not point to an executable file")

    suffixes = (".exe", "") if os.name == "nt" else ("",)
    for directory in bin_dirs:
        for suffix in suffixes:
            candidate = directory / f"{name}{suffix}"
            if candidate.is_file():
                return candidate

    found = shutil.which(name)
    if found:
        return Path(found)
    raise LauncherError(
        f"could not find `{name}` on PATH (pass --bin-dir or set {env_key})"
    )


def _azcrate_command(
    mode: str,
    binary: Path,
    crate_dir: Path,
    registry_origin: str,
    allow_insecure_http: bool,
) -> tuple[str, list[str], int]:
    cmd = [
        str(binary),
        "serve",
        "--registry",
        registry_origin,
        "--location",
        str(crate_dir),
    ]
    if allow_insecure_http:
        cmd.append("--allow-insecure-http")
    if mode == "light":
        cmd.extend(["--auth", "off"])
    elif mode == "azguard":
        cmd.extend(
            [
                "--auth",
                "jwks",
                "--jwks-url",
                JWKS_URL,
                "--issuer",
                ISSUER_V1,
                "--issuer",
                ISSUER_V2,
                "--audience",
                REGISTRY_AUDIENCE,
            ]
        )
    else:
        raise LauncherError(f"unsupported mode: {mode}")
    return ("azcrate", cmd, ADMIN_PORTS["azcrate"])


def build_commands(
    mode: str,
    binaries: dict[str, Path],
    state_dir: Path,
    seed_file: Path,
    *,
    with_ui: bool = False,
    with_azcrate: bool = False,
    with_azforge: bool = False,
    azcrate_registry: str = DEFAULT_AZCRATE_REGISTRY,
    azcrate_allow_insecure_http: bool = False,
) -> list[tuple[str, list[str], int]]:
    """Returns ordered (service_name, argv, admin_port) tuples for `mode`."""
    vault_dir = state_dir / "vault"
    crate_dir = state_dir / "crate"
    prefix: list[tuple[str, list[str], int]] = []
    if with_ui:
        prefix.append(
            (
                "azuniverse",
                [str(binaries["azuniverse"]), "serve", "--location", str(state_dir / "host"), "--no-identity"],
                ADMIN_PORTS["azuniverse"],
            )
        )
    suffix: list[tuple[str, list[str], int]] = []
    if with_azcrate:
        suffix.append(
            _azcrate_command(
                mode,
                binaries["azcrate"],
                crate_dir,
                azcrate_registry,
                azcrate_allow_insecure_http,
            )
        )
    if with_azforge:
        suffix.append(
            (
                "azforge",
                [str(binaries["azforge"]), "serve", "--in-memory", "--shutdown-on-stdin-eof"],
                ADMIN_PORTS["azforge"],
            )
        )

    if mode == "light":
        return (
            prefix
            + [
                (
                    "azuifer",
                    [str(binaries["azuifer"]), "serve", "--in-memory"],
                    ADMIN_PORTS["azuifer"],
                ),
                (
                    "azcipher",
                    [
                        str(binaries["azcipher"]),
                        "serve",
                        "--in-memory",
                        "--location",
                        str(vault_dir),
                        "--tls-generate",
                        "--auth",
                        "off",
                    ],
                    ADMIN_PORTS["azcipher"],
                ),
                (
                    "azbus",
                    [
                        str(binaries["azbus"]),
                        "serve",
                        "--in-memory",
                        "--queue",
                        "orders",
                        "--auth",
                        "sas",
                    ],
                    ADMIN_PORTS["azbus"],
                ),
            ]
            + suffix
        )

    if mode == "azguard":
        return (
            prefix
            + [
                (
                    "azguard",
                    [
                        str(binaries["azguard"]),
                        "serve",
                        "--in-memory",
                        "--seed",
                        str(seed_file),
                    ],
                    ADMIN_PORTS["azguard"],
                ),
                (
                    "azcipher",
                    [
                        str(binaries["azcipher"]),
                        "serve",
                        "--in-memory",
                        "--location",
                        str(vault_dir),
                        "--tls-generate",
                        "--auth",
                        "jwks",
                        "--authz",
                        "roles",
                        "--jwks-url",
                        JWKS_URL,
                        "--jwks-issuer",
                        ISSUER_V1,
                        "--jwks-issuer",
                        ISSUER_V2,
                    ],
                    ADMIN_PORTS["azcipher"],
                ),
                (
                    "azuifer",
                    [
                        str(binaries["azuifer"]),
                        "serve",
                        "--in-memory",
                        "--oauth",
                        "jwks",
                        "--oauth-jwks",
                        JWKS_URL,
                        "--oauth-issuer",
                        f"{ISSUER_V1},{ISSUER_V2}",
                        "--oauth-audience",
                        STORAGE_AUDIENCES,
                    ],
                    ADMIN_PORTS["azuifer"],
                ),
                (
                    "azbus",
                    [
                        str(binaries["azbus"]),
                        "serve",
                        "--in-memory",
                        "--queue",
                        "orders",
                        "--auth",
                        "jwks",
                        "--authz",
                        "roles",
                        "--jwks-url",
                        JWKS_URL,
                        "--jwks-issuer",
                        ISSUER_V1,
                        "--jwks-issuer",
                        ISSUER_V2,
                        "--jwks-audience",
                        SERVICEBUS_AUDIENCE,
                    ],
                    ADMIN_PORTS["azbus"],
                ),
            ]
            + suffix
        )

    raise LauncherError(f"unsupported mode: {mode}")


def build_registrations(
    mode: str,
    *,
    with_azcrate: bool = False,
    with_azforge: bool = False,
    azcrate_allow_insecure_http: bool = False,
) -> list[dict[str, Any]]:
    """Builds /discovery/register payloads for every emulator started in `mode`."""
    names = ["azuifer", "azcipher", "azbus"]
    if mode == "azguard":
        names = ["azguard", *names]
    if with_azcrate:
        names.append("azcrate")
    if with_azforge:
        names.append("azforge")
    registrations: list[dict[str, Any]] = []
    for name in names:
        if name == "azcrate":
            scheme = "http" if azcrate_allow_insecure_http else "https"
            endpoints = [
                {"name": "registry", "url": f"{scheme}://127.0.0.1:10060", "port": 10060}
            ]
        else:
            endpoints = SERVICE_ENDPOINTS[name]
        registrations.append(
            {
                "name": name,
                "admin_url": f"http://127.0.0.1:{ADMIN_PORTS[name]}",
                "endpoints": endpoints,
            }
        )
    return registrations


def register_service(host_admin_url: str, payload: dict[str, Any], token: str) -> None:
    """Registers a running emulator with the local Azuniverse host."""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    req = urllib.request.Request(
        f"{host_admin_url.rstrip('/')}/discovery/register",
        data=json.dumps(payload).encode("utf-8"),
        method="POST",
        headers={
            "Authorization": f"Bearer {token}",
            "Content-Type": "application/json",
            "x-azuniverse-ui": "1",
        },
    )
    try:
        with opener.open(req, timeout=5.0) as resp:
            if resp.status != 200:
                raise LauncherError(
                    f"failed to register {payload['name']} with host (HTTP {resp.status})"
                )
    except (OSError, URLError) as err:
        raise LauncherError(f"failed to register {payload['name']} with host: {err}") from err


def wait_ready(name: str, port: int, proc: subprocess.Popen[str], timeout_s: float) -> None:
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    url = f"http://127.0.0.1:{port}/readyz"
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            stderr = proc.stderr.read() if proc.stderr else ""
            raise LauncherError(
                f"{name} exited early (code {proc.returncode}): {stderr[-400:].strip()}"
            )
        try:
            with opener.open(url, timeout=1.5) as resp:
                if resp.status == 200:
                    return
        except (OSError, URLError):
            pass
        time.sleep(0.15)
    raise LauncherError(f"{name} did not report ready at {url} within {timeout_s:.0f}s")


def stop_all(procs: list[tuple[str, subprocess.Popen[str]]]) -> None:
    # Match the host's ten-second grace for products that clean up on stdin EOF.
    grace = 5.0
    for _, proc in reversed(procs):
        if proc.poll() is None:
            if proc.stdin is not None:
                proc.stdin.close()
                grace = 10.0
            else:
                proc.terminate()
    deadline = time.monotonic() + grace
    for _, proc in reversed(procs):
        remaining = max(0.0, deadline - time.monotonic())
        if proc.poll() is None:
            try:
                proc.wait(timeout=remaining)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Start the local Azuniverse emulator stack in light or azguard mode."
    )
    parser.add_argument(
        "--mode",
        choices=("light", "azguard"),
        default=os.environ.get("LOCAL_STACK_MODE", "light"),
        help="light: 3 services (CI / fast dev, default); azguard: 4 services with live --jwks-url + RBAC.",
    )
    parser.add_argument(
        "--with-ui",
        action="store_true",
        help="Also start the optional `azuniverse` host and register the stack for the /ui Workbench.",
    )
    parser.add_argument(
        "--with-azforge",
        action="store_true",
        help="Also start a local azforge development build (disposable Git repositories on 10070, admin 10071).",
    )
    parser.add_argument(
        "--with-azcrate",
        action="store_true",
        help="Also start `azcrate` (ACR/OCI facade on 10060/10061; requires a running OCI backend at --azcrate-registry).",
    )
    parser.add_argument(
        "--azcrate-registry",
        default=os.environ.get("AZCRATE_REGISTRY", DEFAULT_AZCRATE_REGISTRY),
        help=f"Upstream OCI registry origin for --with-azcrate (default: {DEFAULT_AZCRATE_REGISTRY}).",
    )
    parser.add_argument(
        "--azcrate-allow-insecure-http",
        action="store_true",
        help="Pass --allow-insecure-http to `azcrate serve` instead of its default generated local CA HTTPS.",
    )
    parser.add_argument(
        "--run-example",
        action="store_true",
        help="Run order_flow.py after all emulators report ready, then shut down cleanly.",
    )
    parser.add_argument(
        "--bin-dir",
        action="append",
        type=Path,
        default=[],
        help="Extra directory to search for emulator binaries (repeatable).",
    )
    parser.add_argument(
        "--state-dir",
        type=Path,
        default=HERE / "state",
        help="Directory for Azcipher's generated local CA (default: ./state).",
    )
    parser.add_argument(
        "--ready-timeout",
        type=float,
        default=20.0,
        help="Seconds to wait for each emulator's /readyz endpoint (default: 20).",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    needed = ["azuifer", "azcipher", "azbus"]
    if args.mode == "azguard":
        needed = ["azguard", *needed]
    if args.with_azcrate:
        needed.append("azcrate")
    if args.with_azforge:
        needed.append("azforge")
    if args.with_ui:
        needed = ["azuniverse", *needed]

    binaries = {name: find_binary(name, args.bin_dir) for name in needed}
    (args.state_dir / "vault").mkdir(parents=True, exist_ok=True)
    if args.with_azcrate:
        (args.state_dir / "crate").mkdir(parents=True, exist_ok=True)
    specs = build_commands(
        args.mode,
        binaries,
        args.state_dir,
        HERE / "azguard.toml",
        with_ui=args.with_ui,
        with_azcrate=args.with_azcrate,
        with_azforge=args.with_azforge,
        azcrate_registry=args.azcrate_registry,
        azcrate_allow_insecure_http=args.azcrate_allow_insecure_http,
    )

    procs: list[tuple[str, subprocess.Popen[str]]] = []
    stopping = False

    def handle_sig(_signum: int, _frame: object) -> None:
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGINT, handle_sig)
    if hasattr(signal, "SIGTERM"):
        signal.signal(signal.SIGTERM, handle_sig)

    try:
        print(f"Starting local stack ({args.mode} mode)...")
        tokens = {name: secrets.token_hex(32) for name, _, _ in specs} if args.with_ui else {}
        for name, cmd, admin_port in specs:
            env = os.environ.copy()
            if name in tokens:
                env.pop(f"{name.upper()}_ADMIN_TOKEN_FILE", None)
                env.pop("AZUNIVERSE_ADMIN_URL", None)
                if name == "azuniverse":
                    env.pop("AZUNIVERSE_ADMIN_TOKEN", None)  # Host writes its private token file.
                else:
                    env[f"{name.upper()}_ADMIN_TOKEN"] = tokens[name]
            proc = subprocess.Popen(
                cmd,
                env=env,
                stdin=subprocess.PIPE if "--shutdown-on-stdin-eof" in cmd else None,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            procs.append((name, proc))
            wait_ready(name, admin_port, proc, args.ready_timeout)
            print(f"  ready  {name:10s} (admin http://127.0.0.1:{admin_port}/readyz)")

        if args.with_ui:
            host_url = f"http://127.0.0.1:{ADMIN_PORTS['azuniverse']}"
            token_file = args.state_dir / "host" / "admin-token"
            try:
                host_token = token_file.read_text(encoding="ascii").strip()
            except (OSError, UnicodeError) as error:
                raise LauncherError(f"could not read the Workbench token file at {token_file}") from error
            for reg in build_registrations(
                args.mode,
                with_azcrate=args.with_azcrate,
                with_azforge=args.with_azforge,
                azcrate_allow_insecure_http=args.azcrate_allow_insecure_http,
            ):
                register_service(host_url, {**reg, "admin_token": tokens[reg["name"]]}, host_token)
            print(f"  admin token file: {token_file}")
            print(f"  ui     {host_url}/ui")

        if args.run_example:
            print()
            env = os.environ.copy()
            env["VAULT_CA"] = str(args.state_dir / "vault" / "azcipher-ca.pem")
            result = subprocess.run(
                [sys.executable, str(HERE / "order_flow.py"), "--mode", args.mode],
                env=env,
                check=False,
            )
            return result.returncode

        print("\nStack is running. Press Ctrl-C to stop all emulators.")
        while not stopping:
            for name, proc in procs:
                if proc.poll() is not None:
                    raise LauncherError(f"{name} exited unexpectedly with code {proc.returncode}")
            time.sleep(0.25)
        print("\nStopping emulators...")
        return 0
    finally:
        stop_all(procs)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except LauncherError as failure:
        print(f"FAILED: {failure}", file=sys.stderr)
        sys.exit(1)
