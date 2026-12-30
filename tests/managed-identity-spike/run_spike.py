# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Stdlib-only driver for the 5-SDK DefaultAzureCredential managed-identity spike.

Starts `azuniverse serve --in-memory --managed-identity`, fetches
`IDENTITY_ENDPOINT` and `IDENTITY_HEADER` from `POST /env`, executes an
unmodified official Azure Identity SDK probe in a scrubbed environment, and
verifies both the returned JWT claims and `azuniverse`'s `/requests` log.

The admin API needs the bearer token from the private file the spawned host
announces (ADR-0031). Only the driver's requests to that host's admin listener
carry it; the SDK probe, its environment and the identity endpoint never see it.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener

SPIKE_DIR = Path(__file__).resolve().parent
REPO_ROOT = SPIKE_DIR.parents[1]
SDKS = ("dotnet", "python", "js", "java", "go")
DEFAULT_SCOPE = "https://storage.azure.com/.default"
MANAGED_IDENTITY_PATH = "/metadata/identity/oauth2/token"
MUTATION_HEADER = "x-azuniverse-ui"
EXPECTED_TENANT = "azuniverse"
ADMIN_TOKEN_ANNOUNCEMENT = "admin token file: "
# The host's own admin settings. Removing them makes the spawned host generate
# a private token file and keep its admin listener on loopback.
HOST_ADMIN_ENV_KEYS = (
    "AZUNIVERSE_ADMIN_TOKEN",
    "AZUNIVERSE_ADMIN_TOKEN_FILE",
    "AZUNIVERSE_ADMIN_BIND",
)
# Same rules as the host's `AdminToken::parse`; the file is small.
ADMIN_TOKEN_MIN_LEN = 32
ADMIN_TOKEN_MAX_LEN = 512
ADMIN_TOKEN_MAX_FILE_BYTES = 4096
LOOPBACK_HOSTS = frozenset({"127.0.0.1", "::1", "localhost"})

SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")
JWT_RE = re.compile(r"eyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}")

SAFE_HOST_ENV_KEYS = frozenset(
    {
        "PATH",
        "PATHEXT",
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "OS",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "COMMONPROGRAMFILES",
        "COMMONPROGRAMFILES(X86)",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "LD_LIBRARY_PATH",
        "DYLD_LIBRARY_PATH",
        "DOTNET_ROOT",
        "DOTNET_MULTILEVEL_LOOKUP",
        "JAVA_HOME",
        "GOROOT",
    }
)

FORBIDDEN_ENV_PREFIXES = (
    "AZURE_",
    "MSI_",
    "IMDS_",
    "ARM_",
    "VSCODE_",
    "MSAL_",
    "ADAL_",
    "AZ_",
)


@dataclass(frozen=True)
class HostEndpoints:
    admin_url: str
    identity_url: str
    admin_token_file: Path


@dataclass(frozen=True)
class VerificationResult:
    passed: bool
    failures: list[str]
    matched_requests: list[dict[str, Any]]


def parse_dotenv(text: str) -> dict[str, str]:
    """Parse dotenv output emitted by `POST /env` (`{"shell": "dotenv"}`)."""
    values: dict[str, str] = {}
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if "=" not in line:
            raise ValueError(f"Malformed dotenv line without '=': {line!r}")
        key, raw_value = line.split("=", 1)
        key = key.strip()
        if not key:
            raise ValueError("Empty key in dotenv output")
        values[key] = _unescape_dotenv_value(raw_value.strip())
    return values


def _unescape_dotenv_value(raw: str) -> str:
    if len(raw) >= 2 and raw[0] == '"' and raw[-1] == '"':
        inner = raw[1:-1]
        out: list[str] = []
        i = 0
        while i < len(inner):
            ch = inner[i]
            if ch == "\\" and i + 1 < len(inner):
                nxt = inner[i + 1]
                if nxt in ("\\", '"', "$"):
                    out.append(nxt)
                    i += 2
                    continue
            out.append(ch)
            i += 1
        return "".join(out)
    if len(raw) >= 2 and raw[0] == "'" and raw[-1] == "'":
        return raw[1:-1]
    return raw


def build_probe_env(
    host_env: dict[str, str],
    identity_endpoint: str,
    identity_header: str,
    scope: str,
    isolated_home: Path,
) -> dict[str, str]:
    """Build a minimal scrubbed env with ONLY IDENTITY_ENDPOINT, IDENTITY_HEADER, and scope.

    Strips all host Azure/CLI/VSCode/cloud credential variables and points home/temp
    directories to an empty temporary directory so DefaultAzureCredential cannot
    fall back to developer credentials or token caches on the host.
    """
    env: dict[str, str] = {}
    for key, value in host_env.items():
        upper = key.upper()
        if upper in SAFE_HOST_ENV_KEYS:
            env[upper] = value

    home_str = str(isolated_home)
    tmp_dir = isolated_home / "tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)
    tmp_str = str(tmp_dir)
    for var in ("HOME", "USERPROFILE", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "APPDATA", "LOCALAPPDATA"):
        env[var] = home_str
    for var in ("TEMP", "TMP", "TMPDIR"):
        env[var] = tmp_str

    env["IDENTITY_ENDPOINT"] = identity_endpoint
    env["IDENTITY_HEADER"] = identity_header
    env["AZUNIVERSE_SCOPE"] = scope

    for key in env:
        upper = key.upper()
        if any(upper.startswith(prefix) for prefix in FORBIDDEN_ENV_PREFIXES):
            raise AssertionError(f"Forbidden credential env var leaked into probe env: {key}")
        if upper.startswith("AZUNIVERSE_") and upper != "AZUNIVERSE_SCOPE":
            raise AssertionError(f"Host setting leaked into probe env: {key}")
        if upper.startswith("IDENTITY_") and upper not in ("IDENTITY_ENDPOINT", "IDENTITY_HEADER"):
            raise AssertionError(f"Unexpected IDENTITY_* env var in probe env: {key}")

    return env


def redact_text(text: str, secret: str = "", *, admin_token: str = "") -> str:
    """Redact IDENTITY_HEADER, the admin token and compact JWTs before logging."""
    redacted = text
    for value in (secret, admin_token):
        if value:
            redacted = redacted.replace(value, "<redacted>")
    redacted = JWT_RE.sub("<redacted-jwt>", redacted)
    return redacted


def build_host_env(host_env: dict[str, str]) -> dict[str, str]:
    """The runner's environment without admin settings meant for another host."""
    return {
        key: value
        for key, value in host_env.items()
        if key.upper() not in HOST_ADMIN_ENV_KEYS
    }


def read_admin_token(path: Path) -> str:
    """Reads the token the spawned host wrote. Errors name the file, never its content."""
    try:
        with path.open("rb") as file:
            raw = file.read(ADMIN_TOKEN_MAX_FILE_BYTES + 1)
    except OSError as err:
        raise RuntimeError(
            f"cannot read the admin token file {path}: {err.strerror or type(err).__name__}"
        ) from None
    if len(raw) > ADMIN_TOKEN_MAX_FILE_BYTES:
        raise RuntimeError(f"the admin token file {path} is larger than {ADMIN_TOKEN_MAX_FILE_BYTES} bytes")
    try:
        token = raw.decode("ascii").strip()
    except UnicodeDecodeError:
        raise RuntimeError(f"the admin token file {path} is not ASCII") from None
    if not (ADMIN_TOKEN_MIN_LEN <= len(token) <= ADMIN_TOKEN_MAX_LEN) or not all(
        33 <= ord(c) <= 126 for c in token
    ):
        raise RuntimeError(
            f"the admin token file {path} does not hold a valid admin token "
            f"({ADMIN_TOKEN_MIN_LEN} to {ADMIN_TOKEN_MAX_LEN} visible ASCII characters)"
        )
    return token


def normalize_resource(value: str) -> str:
    """Normalize an Azure scope or resource URL for audience comparison."""
    trimmed = value.strip()
    if trimmed.endswith("/.default"):
        trimmed = trimmed[: -len("/.default")]
    return trimmed.rstrip("/")


def verify_probe_result(
    probe_output: dict[str, Any],
    *,
    expected_issuer: str,
    expected_scope: str,
    expected_kids: set[str],
    requests_report: dict[str, Any],
    now_ts: int | None = None,
) -> VerificationResult:
    """Verify JWT claims, issuer provenance, and `/requests` audit evidence."""
    failures: list[str] = []
    current_time = int(time.time()) if now_ts is None else now_ts

    if probe_output.get("ok") is not True:
        failures.append(
            f"probe reported ok={probe_output.get('ok')!r} "
            f"({probe_output.get('error_type')}: {probe_output.get('error')})"
        )

    token_sha256 = probe_output.get("token_sha256")
    if not isinstance(token_sha256, str) or not SHA256_HEX_RE.match(token_sha256):
        failures.append("token_sha256 must be a 64-character lowercase hex SHA-256 digest")

    header = probe_output.get("header")
    if not isinstance(header, dict):
        failures.append("header must be a JSON object")
    else:
        if header.get("alg") != "ES256":
            failures.append(f"unexpected JWT alg {header.get('alg')!r} (expected 'ES256')")
        kid = header.get("kid")
        if not isinstance(kid, str) or not kid:
            failures.append("JWT header missing non-empty kid")
        elif expected_kids and kid not in expected_kids:
            failures.append(f"JWT kid {kid!r} not in local issuer JWKS {sorted(expected_kids)!r}")

    claims = probe_output.get("claims")
    exp_value: int | None = None
    if not isinstance(claims, dict):
        failures.append("claims must be a JSON object")
    else:
        iss = claims.get("iss")
        if iss != expected_issuer:
            failures.append(f"JWT iss {iss!r} does not match local issuer {expected_issuer!r}")
        tid = claims.get("tid")
        if tid != EXPECTED_TENANT:
            failures.append(f"JWT tid {tid!r} does not match expected tenant {EXPECTED_TENANT!r}")
        aud = claims.get("aud")
        expected_resource = normalize_resource(expected_scope)
        if not isinstance(aud, str) or normalize_resource(aud) != expected_resource:
            failures.append(
                f"JWT aud {aud!r} does not match requested resource {expected_resource!r}"
            )
        exp = claims.get("exp")
        if isinstance(exp, bool) or not isinstance(exp, int):
            failures.append(f"JWT exp must be an integer Unix timestamp, got {exp!r}")
        else:
            exp_value = exp
            if exp <= current_time:
                failures.append(f"JWT is expired: exp={exp} <= now={current_time}")

    expires_on = probe_output.get("expires_on")
    if isinstance(expires_on, bool) or not isinstance(expires_on, int):
        failures.append(f"expires_on must be an integer Unix timestamp, got {expires_on!r}")
    elif exp_value is not None and abs(expires_on - exp_value) > 5:
        failures.append(
            f"SDK expires_on ({expires_on}) differs from JWT exp ({exp_value}) by >5s"
        )

    entries = requests_report.get("requests")
    matched: list[dict[str, Any]] = []
    if not isinstance(entries, list):
        failures.append("/requests response missing 'requests' list")
    else:
        for entry in entries:
            if (
                isinstance(entry, dict)
                and entry.get("service") == "identity"
                and entry.get("method") == "GET"
                and entry.get("path") == MANAGED_IDENTITY_PATH
                and entry.get("status") == 200
            ):
                matched.append(entry)
        if not matched:
            failures.append(
                f"/requests log has no HTTP 200 GET {MANAGED_IDENTITY_PATH} entry for service='identity'"
            )

    return VerificationResult(
        passed=not failures,
        failures=failures,
        matched_requests=matched,
    )


def parse_startup_lines(lines: list[str]) -> HostEndpoints:
    """Extract admin, identity and admin-token-file lines from `azuniverse serve` stdout."""
    admin_url: str | None = None
    identity_url: str | None = None
    token_file: Path | None = None
    saw_ready = False
    for raw in lines:
        line = raw.strip()
        if line.startswith("admin: "):
            admin_url = line.removeprefix("admin: ").strip().rstrip("/")
        elif line.startswith(ADMIN_TOKEN_ANNOUNCEMENT):
            token_file = Path(line.removeprefix(ADMIN_TOKEN_ANNOUNCEMENT).strip())
        elif line.startswith("identity: "):
            identity_url = line.removeprefix("identity: ").strip().rstrip("/")
        elif line == "ready":
            saw_ready = True
            break
    if not saw_ready or not admin_url or not identity_url:
        raise RuntimeError(
            f"Incomplete azuniverse startup output (admin={admin_url!r}, "
            f"identity={identity_url!r}, ready={saw_ready})"
        )
    if token_file is None:
        raise RuntimeError(
            "azuniverse did not announce an admin token file; the driver needs the "
            "host's private token for its admin requests"
        )
    return HostEndpoints(
        admin_url=admin_url, identity_url=identity_url, admin_token_file=token_file
    )


class _RefuseRedirects(HTTPRedirectHandler):
    def redirect_request(self, *_args: object, **_kwargs: object) -> None:
        return None


def _loopback_opener(*, follow_redirects: bool = True):
    handlers: list[Any] = [ProxyHandler({})]
    if not follow_redirects:
        handlers.append(_RefuseRedirects())
    return build_opener(*handlers)


def http_request(
    url: str,
    *,
    method: str = "GET",
    headers: dict[str, str] | None = None,
    body: bytes | None = None,
    timeout: float = 10.0,
    bearer: str | None = None,
) -> tuple[int, str]:
    req = Request(url, data=body, headers=headers or {}, method=method)
    if bearer is not None:
        # Never copied to a redirect target; authenticated requests refuse redirects too.
        req.add_unredirected_header("Authorization", f"Bearer {bearer}")
    opener = _loopback_opener(follow_redirects=bearer is None)
    try:
        with opener.open(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8")
    except HTTPError as err:
        detail = err.read().decode("utf-8", errors="replace")
        detail = redact_text(detail, admin_token=bearer or "")
        raise RuntimeError(f"HTTP {err.code} from {method} {url}: {detail}") from None
    except URLError as err:
        raise RuntimeError(f"Request failed for {method} {url}: {err.reason}") from None


class AdminClient:
    """Sends the admin token to one loopback admin listener and nowhere else."""

    def __init__(self, base_url: str, token: str) -> None:
        parts = urlsplit(base_url)
        if parts.scheme != "http" or parts.hostname not in LOOPBACK_HOSTS or parts.path not in ("", "/"):
            raise RuntimeError(f"refusing to send the admin token to {base_url!r}; expected a loopback admin URL")
        self.base_url = base_url.rstrip("/")
        self._token = token

    def __repr__(self) -> str:
        return f"AdminClient({self.base_url!r}, token=<redacted>)"

    def redact(self, text: str) -> str:
        return redact_text(text, admin_token=self._token)

    def request(self, method: str, path: str, **kwargs: Any) -> tuple[int, str]:
        if not path.startswith("/"):
            raise ValueError(f"admin path must start with '/': {path!r}")
        return http_request(f"{self.base_url}{path}", method=method, bearer=self._token, **kwargs)

    def get_json(self, path: str) -> dict[str, Any]:
        _, body = self.request("GET", path)
        parsed = json.loads(body)
        if not isinstance(parsed, dict):
            raise RuntimeError(f"Expected JSON object from {self.base_url}{path}")
        return parsed


def fetch_dotenv(admin: AdminClient) -> dict[str, str]:
    payload = json.dumps({"shell": "dotenv"}).encode("utf-8")
    _, body = admin.request(
        "POST",
        "/env",
        headers={
            "content-type": "application/json",
            MUTATION_HEADER: "1",
        },
        body=payload,
    )
    return parse_dotenv(body)


def fetch_json(url: str) -> dict[str, Any]:
    """Unauthenticated GET, for the identity endpoint's public documents."""
    _, body = http_request(url, method="GET")
    parsed = json.loads(body)
    if not isinstance(parsed, dict):
        raise RuntimeError(f"Expected JSON object from {url}")
    return parsed


class AzuniverseHost:
    """Supervises an ephemeral `azuniverse serve --in-memory --managed-identity` process."""

    def __init__(self, binary: Path, startup_timeout: float = 15.0) -> None:
        self._binary = binary
        self._startup_timeout = startup_timeout
        self._proc: subprocess.Popen[str] | None = None
        self._stderr_lines: list[str] = []
        self.endpoints: HostEndpoints | None = None
        self.admin: AdminClient | None = None

    def __enter__(self) -> AzuniverseHost:
        cmd = [
            str(self._binary),
            "serve",
            "--in-memory",
            "--managed-identity",
            "--admin-port",
            "0",
            "--identity-port",
            "0",
            "--shutdown-on-stdin-eof",
        ]
        self._proc = subprocess.Popen(
            cmd,
            env=build_host_env(dict(os.environ)),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        out_queue: queue.Queue[str | None] = queue.Queue()

        def _pump_stdout() -> None:
            assert self._proc is not None and self._proc.stdout is not None
            for line in self._proc.stdout:
                out_queue.put(line)
            out_queue.put(None)

        def _pump_stderr() -> None:
            assert self._proc is not None and self._proc.stderr is not None
            for line in self._proc.stderr:
                self._stderr_lines.append(line.rstrip("\r\n"))

        threading.Thread(target=_pump_stdout, daemon=True).start()
        threading.Thread(target=_pump_stderr, daemon=True).start()

        deadline = time.monotonic() + self._startup_timeout
        seen: list[str] = []
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                self._stop()
                stderr_tail = "\n".join(self._stderr_lines[-20:])
                raise RuntimeError(
                    f"Timed out waiting for azuniverse readiness. stdout={seen!r} stderr={stderr_tail!r}"
                )
            try:
                item = out_queue.get(timeout=min(0.25, remaining))
            except queue.Empty:
                continue
            if item is None:
                self._stop()
                stderr_tail = "\n".join(self._stderr_lines[-20:])
                raise RuntimeError(
                    f"azuniverse exited before readiness. stdout={seen!r} stderr={stderr_tail!r}"
                )
            seen.append(item)
            if item.strip() == "ready":
                try:
                    self.endpoints = parse_startup_lines(seen)
                    # The in-memory host removes this file when it stops, so read it now.
                    token = read_admin_token(self.endpoints.admin_token_file)
                    self.admin = AdminClient(self.endpoints.admin_url, token)
                except Exception:
                    self._stop()
                    raise
                return self

    def __exit__(self, *_exc: object) -> None:
        self._stop()

    def _stop(self) -> None:
        proc = self._proc
        if proc is None:
            return
        self._proc = None
        try:
            if proc.stdin is not None and not proc.stdin.closed:
                proc.stdin.close()
        except OSError:
            pass
        try:
            proc.wait(timeout=5)
            return
        except subprocess.TimeoutExpired:
            pass
        try:
            proc.terminate()
            proc.wait(timeout=3)
            return
        except (OSError, subprocess.TimeoutExpired):
            pass
        try:
            proc.kill()
            proc.wait(timeout=3)
        except (OSError, subprocess.TimeoutExpired):
            pass


def resolve_azuniverse_binary(explicit: Path | None) -> Path:
    if explicit is not None:
        if not explicit.is_file():
            raise FileNotFoundError(f"azuniverse binary not found at {explicit}")
        return explicit
    exe = "azuniverse.exe" if os.name == "nt" else "azuniverse"
    candidates: list[Path] = []
    cargo_target = os.environ.get("CARGO_TARGET_DIR")
    if cargo_target:
        candidates.append(Path(cargo_target) / "debug" / exe)
    candidates.append(REPO_ROOT / "target" / "debug" / exe)
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    on_path = shutil.which("azuniverse")
    if on_path:
        return Path(on_path)
    raise FileNotFoundError(
        "Could not locate azuniverse binary. Pass --azuniverse or run "
        "`cargo build --locked --bin azuniverse` first."
    )


def _which_cmd(name: str) -> str:
    if os.name == "nt":
        for candidate in (f"{name}.cmd", f"{name}.exe", name):
            found = shutil.which(candidate)
            if found:
                return found
    found = shutil.which(name)
    if not found:
        raise FileNotFoundError(f"Required tool not found on PATH: {name}")
    return found


def _venv_python(venv_dir: Path) -> Path:
    if os.name == "nt":
        return venv_dir / "Scripts" / "python.exe"
    return venv_dir / "bin" / "python"


def _stage_files(src_dir: Path, dst_dir: Path, rel_paths: list[str]) -> None:
    dst_dir.mkdir(parents=True, exist_ok=True)
    for rel in rel_paths:
        src = src_dir / rel
        dst = dst_dir / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dst)


def prepare_sdk(sdk: str, work_dir: Path, venv_dir: Path) -> None:
    """Restore/build SDK probe dependencies outside the repository worktree."""
    src_dir = SPIKE_DIR / sdk
    stage_dir = work_dir / sdk

    if sdk == "python":
        py = _venv_python(venv_dir)
        if not py.is_file():
            subprocess.run([sys.executable, "-m", "venv", str(venv_dir)], check=True)
        subprocess.run(
            [str(py), "-m", "pip", "install", "--quiet", "-r", str(src_dir / "requirements.txt")],
            check=True,
        )
        return

    if sdk == "js":
        _stage_files(src_dir, stage_dir, ["package.json", "probe.mjs"])
        npm = _which_cmd("npm")
        subprocess.run(
            [npm, "install", "--no-audit", "--no-fund"],
            cwd=stage_dir,
            check=True,
        )
        return

    if sdk == "dotnet":
        _stage_files(src_dir, stage_dir, ["Probe.csproj", "Program.cs"])
        dotnet = _which_cmd("dotnet")
        out_dir = stage_dir / "out"
        subprocess.run(
            [dotnet, "build", "-c", "Release", "-o", str(out_dir), str(stage_dir / "Probe.csproj")],
            cwd=stage_dir,
            check=True,
        )
        return

    if sdk == "java":
        _stage_files(src_dir, stage_dir, ["pom.xml", "src/main/java/SpikeProbe.java"])
        mvn = _which_cmd("mvn")
        subprocess.run(
            [
                mvn,
                "-B",
                "-q",
                "compile",
                "dependency:copy-dependencies",
                "-DoutputDirectory=target/dependency",
            ],
            cwd=stage_dir,
            check=True,
        )
        return

    if sdk == "go":
        _stage_files(src_dir, stage_dir, ["go.mod", "main.go"])
        go_bin = _which_cmd("go")
        exe_name = "probe.exe" if os.name == "nt" else "probe"
        subprocess.run([go_bin, "mod", "tidy"], cwd=stage_dir, check=True)
        subprocess.run([go_bin, "build", "-o", str(stage_dir / exe_name), "."], cwd=stage_dir, check=True)
        return

    raise ValueError(f"Unsupported SDK: {sdk}")


def _probe_command(sdk: str, work_dir: Path, venv_dir: Path) -> tuple[list[str], Path]:
    stage_dir = work_dir / sdk
    if sdk == "python":
        py = _venv_python(venv_dir)
        if not py.is_file():
            prepare_sdk(sdk, work_dir, venv_dir)
        return [str(py), str(SPIKE_DIR / "python" / "probe.py")], SPIKE_DIR / "python"

    if sdk == "js":
        if not (stage_dir / "node_modules").is_dir():
            prepare_sdk(sdk, work_dir, venv_dir)
        else:
            _stage_files(SPIKE_DIR / "js", stage_dir, ["probe.mjs"])
        return [_which_cmd("node"), str(stage_dir / "probe.mjs")], stage_dir

    if sdk == "dotnet":
        dll = stage_dir / "out" / "Probe.dll"
        if not dll.is_file():
            prepare_sdk(sdk, work_dir, venv_dir)
        return [_which_cmd("dotnet"), str(dll)], stage_dir / "out"

    if sdk == "java":
        classes = stage_dir / "target" / "classes"
        deps = stage_dir / "target" / "dependency"
        if not (classes / "SpikeProbe.class").is_file() or not deps.is_dir():
            prepare_sdk(sdk, work_dir, venv_dir)
        classpath = f"{classes}{os.pathsep}{deps}/*"
        return [_which_cmd("java"), "-cp", classpath, "SpikeProbe"], stage_dir

    if sdk == "go":
        exe = stage_dir / ("probe.exe" if os.name == "nt" else "probe")
        if not exe.is_file():
            prepare_sdk(sdk, work_dir, venv_dir)
        return [str(exe)], stage_dir

    raise ValueError(f"Unsupported SDK: {sdk}")


def extract_json_object(stdout: str) -> dict[str, Any]:
    """Extract the sanitized JSON object printed by an SDK probe."""
    text = stdout.strip()
    if not text:
        raise ValueError("Probe produced empty stdout")
    for line in reversed(text.splitlines()):
        candidate = line.strip()
        if candidate.startswith("{") and candidate.endswith("}"):
            parsed = json.loads(candidate)
            if isinstance(parsed, dict):
                return parsed
    parsed = json.loads(text)
    if not isinstance(parsed, dict):
        raise ValueError("Probe output was not a JSON object")
    return parsed


def run_probe(
    *,
    sdk: str,
    azuniverse_bin: Path,
    scope: str,
    work_dir: Path,
    venv_dir: Path,
    timeout: int,
) -> int:
    cmd, cwd = _probe_command(sdk, work_dir, venv_dir)

    with AzuniverseHost(azuniverse_bin) as host:
        assert host.endpoints is not None and host.admin is not None
        dotenv = fetch_dotenv(host.admin)
        identity_endpoint = dotenv.get("IDENTITY_ENDPOINT", "")
        identity_header = dotenv.get("IDENTITY_HEADER", "")
        if not identity_endpoint or not identity_header:
            raise RuntimeError(
                "POST /env did not return IDENTITY_ENDPOINT and IDENTITY_HEADER"
            )

        openid = fetch_json(
            f"{host.endpoints.identity_url}/{EXPECTED_TENANT}/v2.0/.well-known/openid-configuration"
        )
        expected_issuer = str(openid["issuer"])
        jwks = fetch_json(f"{host.endpoints.identity_url}/jwks")
        expected_kids = {
            str(key["kid"])
            for key in jwks.get("keys", [])
            if isinstance(key, dict) and key.get("kid")
        }

        with tempfile.TemporaryDirectory(prefix=f"azuniverse-mi-home-{sdk}-") as home_tmp:
            probe_env = build_probe_env(
                dict(os.environ),
                identity_endpoint=identity_endpoint,
                identity_header=identity_header,
                scope=scope,
                isolated_home=Path(home_tmp),
            )
            result = subprocess.run(
                cmd,
                cwd=cwd,
                env=probe_env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout,
                check=False,
            )

        requests_report = host.admin.get_json("/requests?service=identity&limit=100")
        admin = host.admin

    safe_stdout = admin.redact(redact_text(result.stdout, identity_header))
    safe_stderr = admin.redact(redact_text(result.stderr, identity_header))

    probe_json: dict[str, Any]
    try:
        probe_json = extract_json_object(safe_stdout)
    except (ValueError, json.JSONDecodeError) as err:
        probe_json = {
            "ok": False,
            "sdk": sdk,
            "error_type": type(err).__name__,
            "error": f"unparseable probe output (exit={result.returncode}): {err}",
        }

    verification = verify_probe_result(
        probe_json,
        expected_issuer=expected_issuer,
        expected_scope=scope,
        expected_kids=expected_kids,
        requests_report=requests_report,
    )

    summary = {
        "sdk": sdk,
        "passed": verification.passed and result.returncode == 0,
        "probe_exit_code": result.returncode,
        "expected_issuer": expected_issuer,
        "expected_scope": scope,
        "probe_result": probe_json,
        "identity_requests_seen": requests_report.get("requests", []),
        "failures": verification.failures,
    }
    print(json.dumps(summary, indent=2, sort_keys=True))
    if safe_stderr.strip():
        print(f"[{sdk} stderr]\n{safe_stderr.strip()}", file=sys.stderr)

    if result.returncode != 0 or not verification.passed:
        return 1
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", choices=SDKS, required=True, help="SDK probe to run")
    parser.add_argument(
        "--azuniverse",
        type=Path,
        default=None,
        help="Path to the azuniverse binary (auto-detected if omitted)",
    )
    parser.add_argument(
        "--scope",
        default=DEFAULT_SCOPE,
        help=f"Requested token scope (default: {DEFAULT_SCOPE})",
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        default=Path(tempfile.gettempdir()) / "azuniverse-managed-identity-spike",
        help="Scratch directory for staged SDK builds outside the repository",
    )
    parser.add_argument(
        "--venv",
        type=Path,
        default=None,
        help="Virtualenv directory for the Python SDK probe",
    )
    parser.add_argument(
        "--prepare-only",
        action="store_true",
        help="Install/build dependencies for --sdk without running the probe",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=120,
        help="Probe execution timeout in seconds (default: 120)",
    )
    args = parser.parse_args(argv)

    work_dir = args.work_dir.resolve()
    venv_dir = (args.venv or (work_dir / "python-venv")).resolve()

    if args.prepare_only:
        prepare_sdk(args.sdk, work_dir, venv_dir)
        print(f"prepared {args.sdk} in {work_dir}")
        return 0

    azuniverse_bin = resolve_azuniverse_binary(args.azuniverse)
    return run_probe(
        sdk=args.sdk,
        azuniverse_bin=azuniverse_bin,
        scope=args.scope,
        work_dir=work_dir,
        venv_dir=venv_dir,
        timeout=args.timeout,
    )


if __name__ == "__main__":
    raise SystemExit(main())
