"""Offline unit tests for the managed-identity spike driver."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run_spike


class DotenvParsingTests(unittest.TestCase):
    def test_parses_azuniverse_dotenv_with_escapes(self) -> None:
        raw = (
            'IDENTITY_ENDPOINT="http://127.0.0.1:41234/metadata/identity/oauth2/token"\n'
            'IDENTITY_HEADER="sec\\"ret\\\\$value"\n'
            'SSL_CERT_FILE="C:\\\\Users\\\\dev\\\\ca.pem"\n'
        )
        parsed = run_spike.parse_dotenv(raw)
        self.assertEqual(
            parsed["IDENTITY_ENDPOINT"],
            "http://127.0.0.1:41234/metadata/identity/oauth2/token",
        )
        self.assertEqual(parsed["IDENTITY_HEADER"], 'sec"ret\\$value')
        self.assertEqual(parsed["SSL_CERT_FILE"], r"C:\Users\dev\ca.pem")

    def test_ignores_comments_and_blank_lines(self) -> None:
        raw = "\n# comment\nIDENTITY_ENDPOINT='http://127.0.0.1:10011/metadata/identity/oauth2/token'\n"
        parsed = run_spike.parse_dotenv(raw)
        self.assertEqual(
            parsed,
            {"IDENTITY_ENDPOINT": "http://127.0.0.1:10011/metadata/identity/oauth2/token"},
        )

    def test_rejects_malformed_line(self) -> None:
        with self.assertRaises(ValueError):
            run_spike.parse_dotenv("NOT_A_KEY_VALUE_LINE\n")


class EnvScrubbingTests(unittest.TestCase):
    def test_strips_azure_and_cloud_credentials_and_isolates_home(self) -> None:
        host_env = {
            "PATH": "/usr/bin:/bin",
            "HOME": "/home/real-dev",
            "USERPROFILE": r"C:\Users\real-dev",
            "APPDATA": r"C:\Users\real-dev\AppData\Roaming",
            "LOCALAPPDATA": r"C:\Users\real-dev\AppData\Local",
            "AZURE_CLIENT_ID": "real-client",
            "AZURE_TENANT_ID": "real-tenant",
            "AZURE_CLIENT_SECRET": "real-secret",
            "AZURE_FEDERATED_TOKEN_FILE": "/var/run/token",
            "MSI_ENDPOINT": "http://169.254.169.254/msi",
            "MSI_SECRET": "host-msi-secret",
            "IMDS_ENDPOINT": "http://169.254.169.254",
            "IDENTITY_SERVER_THUMBPRINT": "deadbeef",
            "VSCODE_IPC_HOOK": "/tmp/vscode.sock",
            "HTTP_PROXY": "http://proxy.internal:8080",
            "HTTPS_PROXY": "http://proxy.internal:8080",
            "SSL_CERT_FILE": "/etc/ssl/custom.pem",
            "AZUNIVERSE_ADMIN_TOKEN": TOKEN,
            "AZUNIVERSE_ADMIN_TOKEN_FILE": "/run/secrets/admin-token",
        }
        with tempfile.TemporaryDirectory() as tmp:
            isolated = Path(tmp)
            env = run_spike.build_probe_env(
                host_env,
                identity_endpoint="http://127.0.0.1:12345/metadata/identity/oauth2/token",
                identity_header="local-test-header",
                scope=run_spike.DEFAULT_SCOPE,
                isolated_home=isolated,
            )
            self.assertEqual(env["PATH"], "/usr/bin:/bin")
            self.assertEqual(
                env["IDENTITY_ENDPOINT"],
                "http://127.0.0.1:12345/metadata/identity/oauth2/token",
            )
            self.assertEqual(env["IDENTITY_HEADER"], "local-test-header")
            self.assertEqual(env["AZUNIVERSE_SCOPE"], run_spike.DEFAULT_SCOPE)
            self.assertEqual(env["HOME"], str(isolated))
            self.assertEqual(env["USERPROFILE"], str(isolated))
            for forbidden in (
                "AZURE_CLIENT_ID",
                "AZURE_TENANT_ID",
                "AZURE_CLIENT_SECRET",
                "AZURE_FEDERATED_TOKEN_FILE",
                "MSI_ENDPOINT",
                "MSI_SECRET",
                "IMDS_ENDPOINT",
                "IDENTITY_SERVER_THUMBPRINT",
                "VSCODE_IPC_HOOK",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "SSL_CERT_FILE",
                "AZUNIVERSE_ADMIN_TOKEN",
                "AZUNIVERSE_ADMIN_TOKEN_FILE",
            ):
                self.assertNotIn(forbidden, env)
            self.assertNotIn(TOKEN, "\n".join(env.values()))

    def test_host_env_drops_inherited_admin_settings(self) -> None:
        env = run_spike.build_host_env(
            {
                "PATH": "/usr/bin",
                "AZUNIVERSE_ADMIN_TOKEN": TOKEN,
                "azuniverse_admin_token_file": "/run/secrets/admin-token",
                "AZUNIVERSE_ADMIN_BIND": "same",
            }
        )
        self.assertEqual(env, {"PATH": "/usr/bin"})


class StartupAndRedactionTests(unittest.TestCase):
    def test_parses_startup_lines(self) -> None:
        endpoints = run_spike.parse_startup_lines(
            [
                "admin: http://127.0.0.1:50001\n",
                "admin token file: /tmp/azuniverse-admin-x/admin-token\n",
                "identity: http://127.0.0.1:50002\n",
                "ready\n",
            ]
        )
        self.assertEqual(endpoints.admin_url, "http://127.0.0.1:50001")
        self.assertEqual(endpoints.identity_url, "http://127.0.0.1:50002")
        self.assertEqual(
            endpoints.admin_token_file, Path("/tmp/azuniverse-admin-x/admin-token")
        )

    def test_requires_an_announced_admin_token_file(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "admin token file"):
            run_spike.parse_startup_lines(
                [
                    "admin: http://127.0.0.1:50001\n",
                    "identity: http://127.0.0.1:50002\n",
                    "ready\n",
                ]
            )

    def test_redacts_header_secret_and_jwt(self) -> None:
        sample = (
            "header=super-secret-header admin=azadm_super-secret-admin-token-0123456789 "
            "token=eyJhbGciOiJFUzI1NiJ9.eyJpc3MiOiJsb2NhbCJ9.c2lnbmF0dXJlMTIz"
        )
        cleaned = run_spike.redact_text(
            sample,
            secret="super-secret-header",
            admin_token="azadm_super-secret-admin-token-0123456789",
        )
        self.assertNotIn("super-secret-header", cleaned)
        self.assertNotIn("super-secret-admin-token", cleaned)
        self.assertNotIn("eyJhbGci", cleaned)
        self.assertIn("<redacted>", cleaned)
        self.assertIn("<redacted-jwt>", cleaned)


TOKEN = "azadm_" + "0123456789abcdef" * 4


class AdminTokenFileTests(unittest.TestCase):
    def _write(self, folder: str, content: bytes) -> Path:
        path = Path(folder) / "admin-token"
        path.write_bytes(content)
        return path

    def test_reads_the_token_without_its_line_break(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = self._write(tmp, (TOKEN + "\n").encode("ascii"))
            self.assertEqual(run_spike.read_admin_token(path), TOKEN)

    def test_a_missing_file_fails_and_names_the_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "admin-token"
            with self.assertRaisesRegex(RuntimeError, "cannot read the admin token file") as caught:
                run_spike.read_admin_token(path)
            self.assertIn(str(path), str(caught.exception))

    def test_invalid_tokens_fail_without_echoing_the_content(self) -> None:
        secret = "do-not-echo-this-value"
        cases = {
            "empty": b"\n",
            "short": secret.encode("ascii"),
            "space": (secret + " " + secret).encode("ascii"),
            "non-ascii": (secret * 2 + "\u00e9").encode("utf-8"),
            "too large": secret.encode("ascii") * 300,
        }
        for name, content in cases.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as tmp:
                path = self._write(tmp, content)
                with self.assertRaises(RuntimeError) as caught:
                    run_spike.read_admin_token(path)
                self.assertNotIn(secret, str(caught.exception))
                self.assertIsNone(caught.exception.__cause__)


class _Recorder(BaseHTTPRequestHandler):
    """Records each request's Authorization header; `/redirect` points at `/elsewhere`."""

    seen: list[tuple[str, str, str | None]] = []

    def _answer(self) -> None:
        self.rfile.read(int(self.headers.get("content-length") or 0))
        auth = self.headers.get("authorization")
        type(self).seen.append((self.command, self.path, auth))
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("location", "/elsewhere")
            self.send_header("content-length", "0")
            self.end_headers()
            return
        if self.path == "/denied":
            # Echo the header, as a misbehaving server might, to prove redaction.
            body = json.dumps({"error": "unauthorized", "saw": auth}).encode()
            self.send_response(401)
        elif self.path == "/env":
            body = b'IDENTITY_ENDPOINT="http://127.0.0.1:1/x"\nIDENTITY_HEADER="h"\n'
            self.send_response(200)
        else:
            body = b'{"ok": true}'
            self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = do_POST = _answer

    def log_message(self, *_args: object) -> None:
        pass


class AdminClientTests(unittest.TestCase):
    def setUp(self) -> None:
        _Recorder.seen = []
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), _Recorder)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.server.server_port}"
        self.admin = run_spike.AdminClient(self.base, TOKEN)

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def test_admin_requests_carry_the_bearer_and_public_requests_do_not(self) -> None:
        dotenv = run_spike.fetch_dotenv(self.admin)
        self.assertEqual(dotenv["IDENTITY_HEADER"], "h")
        self.admin.get_json("/requests?service=identity&limit=100")
        run_spike.fetch_json(f"{self.base}/jwks")
        self.assertEqual(
            _Recorder.seen,
            [
                ("POST", "/env", f"Bearer {TOKEN}"),
                ("GET", "/requests?service=identity&limit=100", f"Bearer {TOKEN}"),
                ("GET", "/jwks", None),
            ],
        )

    def test_a_refusal_fails_without_revealing_the_token(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "HTTP 401 from GET") as caught:
            self.admin.get_json("/denied")
        self.assertNotIn(TOKEN, str(caught.exception))
        self.assertIsNone(caught.exception.__cause__)

    def test_authenticated_requests_do_not_follow_redirects(self) -> None:
        with self.assertRaisesRegex(RuntimeError, "HTTP 302"):
            self.admin.get_json("/redirect")
        self.assertEqual(_Recorder.seen, [("GET", "/redirect", f"Bearer {TOKEN}")])

    def test_refuses_non_loopback_targets_and_hides_the_token(self) -> None:
        for url in ("http://192.0.2.1:10010", "https://127.0.0.1:10010", "http://127.0.0.1:1/x"):
            with self.subTest(url), self.assertRaisesRegex(RuntimeError, "refusing"):
                run_spike.AdminClient(url, TOKEN)
        self.assertNotIn(TOKEN, repr(self.admin))
        self.assertEqual(self.admin.redact(f"x {TOKEN} y"), "x <redacted> y")


class VerificationTests(unittest.TestCase):
    def _valid_probe_output(self, *, aud: str = "https://storage.azure.com") -> dict:
        return {
            "ok": True,
            "sdk": "python",
            "scope": "https://storage.azure.com/.default",
            "token_sha256": "a" * 64,
            "header": {"alg": "ES256", "typ": "JWT", "kid": "local-kid-1"},
            "claims": {
                "iss": "http://127.0.0.1:50002/azuniverse/v2.0",
                "aud": aud,
                "tid": "azuniverse",
                "exp": 2_000_000_000,
                "iat": 1_999_996_400,
            },
            "expires_on": 2_000_000_000,
        }

    def _valid_requests_report(self) -> dict:
        return {
            "capacity": 1000,
            "recorded": 1,
            "evicted": 0,
            "returned": 1,
            "requests": [
                {
                    "sequence": 1,
                    "service": "identity",
                    "method": "GET",
                    "path": "/metadata/identity/oauth2/token",
                    "query": "api-version=2019-08-01&resource=https%3A%2F%2Fstorage.azure.com",
                    "status": 200,
                }
            ],
        }

    def test_accepts_valid_local_token_and_request_log(self) -> None:
        for aud in ("https://storage.azure.com", "https://storage.azure.com/"):
            with self.subTest(aud=aud):
                result = run_spike.verify_probe_result(
                    self._valid_probe_output(aud=aud),
                    expected_issuer="http://127.0.0.1:50002/azuniverse/v2.0",
                    expected_scope="https://storage.azure.com/.default",
                    expected_kids={"local-kid-1"},
                    requests_report=self._valid_requests_report(),
                    now_ts=1_999_999_000,
                )
                self.assertTrue(result.passed, result.failures)
                self.assertEqual(len(result.matched_requests), 1)

    def test_rejects_foreign_issuer(self) -> None:
        probe = self._valid_probe_output()
        probe["claims"]["iss"] = "https://sts.windows.net/real-tenant/"
        result = run_spike.verify_probe_result(
            probe,
            expected_issuer="http://127.0.0.1:50002/azuniverse/v2.0",
            expected_scope="https://storage.azure.com/.default",
            expected_kids={"local-kid-1"},
            requests_report=self._valid_requests_report(),
            now_ts=1_999_999_000,
        )
        self.assertFalse(result.passed)
        self.assertTrue(any("iss" in failure for failure in result.failures))

    def test_rejects_expired_token(self) -> None:
        probe = self._valid_probe_output()
        result = run_spike.verify_probe_result(
            probe,
            expected_issuer="http://127.0.0.1:50002/azuniverse/v2.0",
            expected_scope="https://storage.azure.com/.default",
            expected_kids={"local-kid-1"},
            requests_report=self._valid_requests_report(),
            now_ts=2_000_000_001,
        )
        self.assertFalse(result.passed)
        self.assertTrue(any("expired" in failure for failure in result.failures))

    def test_rejects_missing_local_request_log_hit(self) -> None:
        result = run_spike.verify_probe_result(
            self._valid_probe_output(),
            expected_issuer="http://127.0.0.1:50002/azuniverse/v2.0",
            expected_scope="https://storage.azure.com/.default",
            expected_kids={"local-kid-1"},
            requests_report={"requests": []},
            now_ts=1_999_999_000,
        )
        self.assertFalse(result.passed)
        self.assertTrue(any("/requests" in failure for failure in result.failures))

    def test_rejects_wrong_audience_and_unknown_kid(self) -> None:
        probe = self._valid_probe_output(aud="https://vault.azure.net")
        probe["header"]["kid"] = "other-kid"
        result = run_spike.verify_probe_result(
            probe,
            expected_issuer="http://127.0.0.1:50002/azuniverse/v2.0",
            expected_scope="https://storage.azure.com/.default",
            expected_kids={"local-kid-1"},
            requests_report=self._valid_requests_report(),
            now_ts=1_999_999_000,
        )
        self.assertFalse(result.passed)
        self.assertTrue(any("aud" in failure for failure in result.failures))
        self.assertTrue(any("kid" in failure for failure in result.failures))


if __name__ == "__main__":
    unittest.main()
