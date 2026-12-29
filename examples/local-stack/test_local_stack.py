"""Offline unit tests for examples/local-stack/up.py."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import up  # noqa: E402


class LocalStackLauncherTests(unittest.TestCase):
    def test_light_mode_commands_omit_azguard_and_use_local_auth(self) -> None:
        bins = {n: Path(f"/fake/{n}") for n in ("azuifer", "azcipher", "azbus")}
        specs = up.build_commands("light", bins, Path("/tmp/state"), Path("/tmp/azguard.toml"))
        names = [name for name, _, _ in specs]
        self.assertEqual(names, ["azuifer", "azcipher", "azbus"])
        azcipher_cmd = dict((n, c) for n, c, _ in specs)["azcipher"]
        azbus_cmd = dict((n, c) for n, c, _ in specs)["azbus"]
        self.assertIn("--auth", azcipher_cmd)
        self.assertIn("off", azcipher_cmd)
        self.assertIn("sas", azbus_cmd)

    def test_azguard_mode_wires_live_jwks_url_across_all_three_services(self) -> None:
        bins = {n: Path(f"/fake/{n}") for n in ("azguard", "azuifer", "azcipher", "azbus")}
        specs = up.build_commands("azguard", bins, Path("/tmp/state"), Path("/tmp/azguard.toml"))
        names = [name for name, _, _ in specs]
        self.assertEqual(names, ["azguard", "azcipher", "azuifer", "azbus"])
        cmds = {name: cmd for name, cmd, _ in specs}
        self.assertIn("--jwks-url", cmds["azcipher"])
        self.assertIn(up.JWKS_URL, cmds["azcipher"])
        self.assertIn("--oauth-jwks", cmds["azuifer"])
        self.assertIn(up.JWKS_URL, cmds["azuifer"])
        self.assertIn("--jwks-url", cmds["azbus"])
        self.assertIn(up.JWKS_URL, cmds["azbus"])
        self.assertIn(up.SERVICEBUS_AUDIENCE, cmds["azbus"])

    def test_find_binary_prefers_bin_dir_and_errors_when_missing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake = root / ("azbus.exe" if up.os.name == "nt" else "azbus")
            fake.write_bytes(b"")
            self.assertEqual(up.find_binary("azbus", [root]), fake)
        with self.assertRaises(up.LauncherError):
            up.find_binary("definitely-not-a-real-binary-xyz", [])

    def test_with_ui_prepends_azuniverse_host_and_builds_registrations(self) -> None:
        bins = {
            n: Path(f"/fake/{n}")
            for n in ("azuniverse", "azguard", "azuifer", "azcipher", "azbus")
        }
        specs = up.build_commands(
            "azguard",
            bins,
            Path("/tmp/state"),
            Path("/tmp/azguard.toml"),
            with_ui=True,
        )
        self.assertEqual(
            [name for name, _, _ in specs],
            ["azuniverse", "azguard", "azcipher", "azuifer", "azbus"],
        )
        self.assertEqual(
            specs[0][1],
            [str(bins["azuniverse"]), "serve", "--location", str(Path("/tmp/state") / "host"), "--no-identity"],
        )
        light_regs = up.build_registrations("light")
        self.assertEqual([r["name"] for r in light_regs], ["azuifer", "azcipher", "azbus"])
        azguard_regs = up.build_registrations("azguard")
        self.assertEqual(
            [r["name"] for r in azguard_regs], ["azguard", "azuifer", "azcipher", "azbus"]
        )

    def test_registers_only_the_http_addresses_that_the_host_accepts(self) -> None:
        for registration in up.build_registrations("azguard", with_azcrate=True, with_azforge=True):
            for endpoint in registration["endpoints"]:
                self.assertRegex(endpoint["url"], r"^https?://", registration["name"])

    def test_register_service_posts_ui_header_and_json_payload(self) -> None:
        received: list[tuple[str, str | None, dict[str, object]]] = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                if self.headers.get("Authorization") != "Bearer synthetic-local-stack-token-for-test":
                    self.send_error(401)
                    return
                received.append((self.path, self.headers.get("x-azuniverse-ui"), body))
                self.send_response(200)
                self.end_headers()

            def log_message(self, _fmt: str, *_args: object) -> None:
                return

        server = HTTPServer(("127.0.0.1", 0), Handler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.handle_request, daemon=True)
        thread.start()
        try:
            payload = up.build_registrations("light")[0]
            up.register_service(f"http://127.0.0.1:{port}", payload, "synthetic-local-stack-token-for-test")
            thread.join(timeout=2.0)
        finally:
            server.server_close()

        self.assertEqual(len(received), 1)
        path, header_val, body = received[0]
        self.assertEqual(path, "/discovery/register")
        self.assertEqual(header_val, "1")
        self.assertEqual(body["name"], "azuifer")
        self.assertEqual(body["admin_url"], "http://127.0.0.1:10005")

    def test_disposable_azforge_registers_git_separately_from_admin(self) -> None:
        args = up.parse_args(["--mode", "light", "--with-ui", "--with-azforge"])
        bins = {
            name: Path("bin") / name
            for name in ("azuniverse", "azuifer", "azcipher", "azbus", "azforge")
        }
        specs = up.build_commands(
            args.mode,
            bins,
            Path("state"),
            Path("azguard.toml"),
            with_ui=args.with_ui,
            with_azforge=args.with_azforge,
        )
        self.assertEqual(
            specs[-1],
            (
                "azforge",
                [str(bins["azforge"]), "serve", "--in-memory", "--shutdown-on-stdin-eof"],
                10071,
            ),
        )
        registrations = up.build_registrations(args.mode, with_azforge=args.with_azforge)
        self.assertEqual(
            [reg for reg in registrations if reg["name"] == "azforge"],
            [
                {
                    "name": "azforge",
                    "admin_url": "http://127.0.0.1:10071",
                    "endpoints": [{"name": "git", "url": "http://127.0.0.1:10070", "port": 10070}],
                }
            ],
        )

    def test_supervised_product_exits_cleanly_on_stdin_eof(self) -> None:
        with subprocess.Popen(
            [sys.executable, "-c", "import sys; sys.stdin.read()"],
            stdin=subprocess.PIPE,
            text=True,
        ) as child:
            up.stop_all([("azforge", child)])
            self.assertEqual(child.returncode, 0)

    def test_with_azcrate_light_mode_uses_auth_off_and_https_by_default(self) -> None:
        bins = {n: Path(f"/fake/{n}") for n in ("azuifer", "azcipher", "azbus", "azcrate")}
        specs = up.build_commands(
            "light",
            bins,
            Path("/tmp/state"),
            Path("/tmp/azguard.toml"),
            with_azcrate=True,
            azcrate_registry="http://127.0.0.1:5050",
        )
        self.assertEqual(
            [name for name, _, _ in specs],
            ["azuifer", "azcipher", "azbus", "azcrate"],
        )
        azcrate_name, azcrate_cmd, azcrate_port = specs[-1]
        self.assertEqual(azcrate_name, "azcrate")
        self.assertEqual(azcrate_port, 10061)
        self.assertIn("--registry", azcrate_cmd)
        self.assertIn("http://127.0.0.1:5050", azcrate_cmd)
        self.assertIn("--auth", azcrate_cmd)
        self.assertIn("off", azcrate_cmd)
        self.assertNotIn("--allow-insecure-http", azcrate_cmd)

    def test_with_azcrate_azguard_mode_wires_live_jwks_url_and_ui_registration(self) -> None:
        bins = {
            n: Path(f"/fake/{n}")
            for n in ("azuniverse", "azguard", "azuifer", "azcipher", "azbus", "azcrate")
        }
        specs = up.build_commands(
            "azguard",
            bins,
            Path("/tmp/state"),
            Path("/tmp/azguard.toml"),
            with_ui=True,
            with_azcrate=True,
            azcrate_allow_insecure_http=True,
        )
        self.assertEqual(
            [name for name, _, _ in specs],
            ["azuniverse", "azguard", "azcipher", "azuifer", "azbus", "azcrate"],
        )
        azcrate_cmd = dict((n, c) for n, c, _ in specs)["azcrate"]
        self.assertIn("--allow-insecure-http", azcrate_cmd)
        self.assertIn("--jwks-url", azcrate_cmd)
        self.assertIn(up.JWKS_URL, azcrate_cmd)
        self.assertIn(up.ISSUER_V1, azcrate_cmd)
        self.assertIn(up.ISSUER_V2, azcrate_cmd)
        self.assertIn("--audience", azcrate_cmd)
        self.assertIn(up.REGISTRY_AUDIENCE, azcrate_cmd)

        https_regs = up.build_registrations("azguard", with_azcrate=True)
        self.assertEqual(
            [r["name"] for r in https_regs],
            ["azguard", "azuifer", "azcipher", "azbus", "azcrate"],
        )
        self.assertEqual(
            https_regs[-1]["endpoints"][0]["url"],
            "https://127.0.0.1:10060",
        )
        http_regs = up.build_registrations(
            "azguard", with_azcrate=True, azcrate_allow_insecure_http=True
        )
        self.assertEqual(
            http_regs[-1]["endpoints"][0]["url"],
            "http://127.0.0.1:10060",
        )


if __name__ == "__main__":
    unittest.main()
