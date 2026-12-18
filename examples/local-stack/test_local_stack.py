"""Offline unit tests for examples/local-stack/up.py."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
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


if __name__ == "__main__":
    unittest.main()
