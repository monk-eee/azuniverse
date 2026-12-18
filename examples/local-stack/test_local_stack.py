"""Offline unit tests for examples/local-stack/up.py."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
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
            [str(bins["azuniverse"]), "serve", "--in-memory", "--no-identity"],
        )
        light_regs = up.build_registrations("light")
        self.assertEqual([r["name"] for r in light_regs], ["azuifer", "azcipher", "azbus"])
        azguard_regs = up.build_registrations("azguard")
        self.assertEqual(
            [r["name"] for r in azguard_regs], ["azguard", "azuifer", "azcipher", "azbus"]
        )

    def test_register_service_posts_ui_header_and_json_payload(self) -> None:
        received: list[tuple[str, str | None, dict[str, object]]] = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:  # noqa: N802
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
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
            up.register_service(f"http://127.0.0.1:{port}", payload)
            thread.join(timeout=2.0)
        finally:
            server.server_close()

        self.assertEqual(len(received), 1)
        path, header_val, body = received[0]
        self.assertEqual(path, "/discovery/register")
        self.assertEqual(header_val, "1")
        self.assertEqual(body["name"], "azuifer")
        self.assertEqual(body["admin_url"], "http://127.0.0.1:10005")


if __name__ == "__main__":
    unittest.main()
