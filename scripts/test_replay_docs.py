"""Check the docs replay offline, with stand-in programs instead of the host."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location("replay_docs", Path(__file__).with_name("replay-docs.py"))
replay = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = replay
spec.loader.exec_module(replay)

FENCE = "```"


def page(*lines: str) -> str:
    return "\n".join(["# Page", "", replay.MARKER, f"{FENCE}console", *lines, FENCE, ""])


class ParseTests(unittest.TestCase):
    def test_reads_only_marked_console_blocks(self):
        text = f"{FENCE}console\n$ azuniverse --version\n{FENCE}\n\n" + page("$ azuniverse -V", "azuniverse 1", "$ azuniverse -h")
        [block] = replay.parse_blocks(text, "page.md")
        self.assertEqual([command.argv for command in block.commands], [["azuniverse", "-V"], ["azuniverse", "-h"]])
        self.assertEqual(block.commands[0].expected, ["azuniverse 1"])
        self.assertEqual(block.commands[0].line, 9)

    def test_marks_a_background_command(self):
        [block] = replay.parse_blocks(page("$ azuniverse serve --in-memory &", "ready"), "page.md")
        self.assertTrue(block.commands[0].background)
        self.assertEqual(block.commands[0].argv, ["azuniverse", "serve", "--in-memory"])

    def test_refuses_a_marker_on_another_fence_or_a_block_without_commands(self):
        with self.assertRaisesRegex(replay.ReplayError, "console fence"):
            replay.parse_blocks(f"{replay.MARKER}\n{FENCE}sh\nazuniverse -V\n{FENCE}\n", "page.md")
        with self.assertRaisesRegex(replay.ReplayError, "must start"):
            replay.parse_blocks(page("azuniverse 1"), "page.md")
        with self.assertRaisesRegex(replay.ReplayError, "never closes"):
            replay.parse_blocks(f"{replay.MARKER}\n{FENCE}console\n$ azuniverse -V\n", "page.md")

    def test_refuses_other_programs_shell_syntax_and_remote_hosts(self):
        refused = {
            "rm -rf data": "only azuniverse and curl",
            "azuniverse env --shell bash > env.sh": "shell syntax",
            "azuniverse -V | cat": "shell syntax",
            "azuniverse -V && azuniverse -h": "shell syntax",
            "azuniverse --location $HOME serve": "shell syntax",
            "curl -fsS https://example.com/": "loopback",
            "curl -fsS http://127.0.0.1:8080/": "block's host",
            "curl -fsS http://127.0.0.1/": "block's host",
            "curl -o out http://127.0.0.1:10010/healthz": "not replayed",
            "curl -fsS": "needs a loopback URL",
            "curl http://127.0.0.1:10010/healthz &": "background",
        }
        for command, reason in refused.items():
            with self.subTest(command), self.assertRaisesRegex(replay.ReplayError, reason):
                replay.parse_command(command, 1, "page.md")
        replay.parse_command("curl -fsS -H 'x-azuniverse-ui: 1' http://localhost:10010/status", 1, "page.md")

    def test_every_marked_block_in_the_repository_is_valid(self):
        blocks = replay.collect(replay.ROOT, replay.markdown_files(replay.ROOT))
        self.assertTrue(blocks)


class NormaliseTests(unittest.TestCase):
    def setUp(self):
        self.run_dir = Path(tempfile.gettempdir()) / "azuniverse-replay-test"
        self.normaliser = replay.Normaliser(self.run_dir, "1.2.3", {10010: 41001, 10011: 41002})

    def test_a_host_binds_ephemeral_ports_and_later_commands_reach_it(self):
        fresh = replay.Normaliser(self.run_dir, "1.2.3")
        self.assertEqual(fresh.command(["azuniverse", "serve", "--in-memory"]),
                         (["azuniverse", "serve", "--in-memory", "--admin-port", "0", "--identity-port", "0"],
                          {10010, 10011}))
        self.assertEqual(fresh.command(["azuniverse", "--location", "./data", "up"])[1], {10010, 10011})
        self.assertEqual(fresh.command(["azuniverse", "serve", "--admin-port", "0", "--no-identity"]),
                         (["azuniverse", "serve", "--admin-port", "0", "--no-identity"], set()))
        with self.assertRaisesRegex(replay.ReplayError, "needs a host started earlier"):
            fresh.command(["azuniverse", "env", "--shell", "bash"])
        with self.assertRaisesRegex(replay.ReplayError, "needs a host started earlier"):
            fresh.command(["curl", "http://127.0.0.1:10010/readyz"])
        fresh.learn("admin: http://127.0.0.1:41001\nworkbench: http://127.0.0.1:41003\n"
                    "identity: http://127.0.0.1:41002\nready", {10010, 10011})
        fresh.learn("admin: http://127.0.0.1:49999", {10010})
        self.assertEqual(fresh.ports, {10010: 41001, 10011: 41002})
        self.assertEqual(fresh.command(["azuniverse", "env", "--shell", "bash"])[0],
                         ["azuniverse", "env", "--shell", "bash", "--admin-url", "http://127.0.0.1:41001"])
        self.assertEqual(fresh.command(["curl", "http://127.0.0.1:10011/x"])[0], ["curl", "http://127.0.0.1:41002/x"])
        self.assertEqual(fresh.command(["azuniverse", "--version"])[0], ["azuniverse", "--version"])

    def test_learns_only_the_ports_it_moved(self):
        fresh = replay.Normaliser(self.run_dir, "1.2.3")
        fresh.learn("admin: http://127.0.0.1:12345\nidentity: http://127.0.0.1:12346", {10011})
        self.assertEqual(fresh.ports, {10011: 12346})

    def test_applies_only_the_documented_normalisations(self):
        printed = (f"admin: http://127.0.0.1:41001\r\nca: {self.run_dir}\\azuniverse-x\\ca.pem\r\n"
                   "Usage: azuniverse.exe\nazuniverse 1.2.3 took 15ms\nazuniverse 1.2.30 on 41001\n\n")
        self.assertEqual(self.normaliser.actual(printed), [
            "admin: http://127.0.0.1:10010",
            "ca: <run>/azuniverse-x/ca.pem",
            "Usage: azuniverse",
            "azuniverse [version] took [duration]",
            "azuniverse 1.2.30 on 41001",
        ])
        self.assertEqual(self.normaliser.expected(["azuniverse 1.2.3", "azuniverse 0.3.0", "in 2s"]),
                         ["azuniverse [version]", "azuniverse 0.3.0", "in [duration]"])

    def test_wildcards_match_within_a_line_and_across_lines(self):
        self.assertTrue(replay.matches(["a [..] c"], ["a b c"]))
        self.assertFalse(replay.matches(["a [..] c"], ["a b", "c"]))
        self.assertTrue(replay.matches(["first", "...", "last"], ["first", "x", "y", "last"]))
        self.assertTrue(replay.matches(["first", "...", "last"], ["first", "last"]))
        self.assertFalse(replay.matches(["first", "last"], ["first", "x", "last"]))
        self.assertFalse(replay.matches(["a.c"], ["abc"]))


class ReplayTests(unittest.TestCase):
    """Runs real processes, with Python standing in for the host binary."""

    def replay_page(self, *lines: str) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "page.md"
            path.write_text(page(*lines), encoding="utf-8")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                status = replay.main([str(path), "--binary", sys.executable])
            return status, out.getvalue()

    def test_a_matching_page_passes(self):
        status, out = self.replay_page("$ azuniverse --version", "Python [..]")
        self.assertEqual(status, 0, out)
        self.assertIn("1 of 1 blocks (1 commands) match", out)

    def test_a_drifted_page_fails_with_a_unified_diff(self):
        status, out = self.replay_page("$ azuniverse --version", "azuniverse 0.3.0")
        self.assertEqual(status, 1)
        self.assertIn("-azuniverse 0.3.0\n+Python ", out)
        self.assertIn("page.md:5 (page)", out)

    def test_a_failing_command_fails_even_when_its_output_matches(self):
        status, out = self.replay_page("$ azuniverse -c 'raise SystemExit(3)'")
        self.assertEqual(status, 1)
        self.assertIn("exit status 3", out)

    def test_a_background_command_is_read_until_ready_and_stopped(self):
        status, out = self.replay_page(
            "$ azuniverse -c 'print(\"ready\", flush=True) or __import__(\"time\").sleep(600)' &",
            "ready",
            "$ azuniverse -c 'print(42)'",
            "42",
        )
        self.assertEqual(status, 0, out)

    def test_a_host_that_does_not_announce_a_moved_port_fails(self):
        status, out = self.replay_page(
            "$ azuniverse -c 'print(\"ready\", flush=True) or __import__(\"time\").sleep(600)' serve &",
            "ready",
        )
        self.assertEqual(status, 1, out)
        self.assertIn("did not announce the port for 10010", out)


PRODUCT_CONFIG = """\
program = "azcipher"
package = "azcipher-server"
env_prefix = "AZCIPHER_"

[[ports]]
port = 10020
announce = '^vault: https://[^:/]+:(\\d+)/?$'
flag = "--port"

[[ports]]
port = 10021
announce = '^admin: http://[^:/]+:(\\d+)/?$'
flag = "--admin-port"
unless = "--no-admin"
"""

AZUNIVERSE_CONFIG = """\
program = "azuniverse"
package = "azuniverse"
env_prefix = "AZUNIVERSE_"
host_subcommands = ["serve", "up"]
ready = '^ready$'

[[ports]]
port = 10010
announce = '^admin: https?://[^:/]+:(\\d+)/?$'
flag = "--admin-port"

[[ports]]
port = 10011
announce = '^identity: https?://[^:/]+:(\\d+)/?$'
flag = "--identity-port"
unless = "--no-identity"

[[routes]]
subcommand = "env"
flag = "--admin-url"
port = 10010
"""

HOST = ("print('vault: https://127.0.0.1:41020', 'admin: http://127.0.0.1:41021', "
        "'metrics: http://127.0.0.1:41099', 'ready', sep=chr(10), flush=True) or __import__('time').sleep(600)")

AZCIPHER_CONFIG = """\
program = "azcipher"
package = "azcipher-server"
env_prefix = "AZCIPHER_"

[[ports]]
port = 10020
announce = '^azcipher data plane: https?://[^:/]+:(\\d+)/?$'
flag = "--port"

[[ports]]
port = 10021
announce = '^azcipher admin: http://[^:/]+:(\\d+)/?$'
flag = "--admin-port"
unless = "--no-admin"
"""

# Like `azcipher serve`: it announces its ports, then more, but never prints `ready`.
QUIET_HOST = ("print('azcipher data plane: https://127.0.0.1:41020', 'azcipher admin: http://127.0.0.1:41021', "
              "'admin token: token-file', sep=chr(10), flush=True) or __import__('time').sleep(600)")


class ConfigTests(unittest.TestCase):
    """A product's replay.toml names its own program, ports and environment prefix."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        (self.root / "Cargo.toml").write_text('[package]\nname = "azcipher-server"\nversion = "9.8.7"\n',
                                              encoding="utf-8")

    def write(self, name: str, text: str) -> Path:
        path = self.root / name
        path.write_text(text, encoding="utf-8")
        return path

    def run_main(self, *args: str) -> tuple[int, str]:
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = replay.main([*args, "--repo-root", str(self.root)])
        return status, out.getvalue() + err.getvalue()

    def test_a_product_runs_only_its_program_and_curl(self):
        config = replay.load_config(self.write("replay.toml", PRODUCT_CONFIG))
        self.assertEqual((config.package, config.bin, config.env_prefix), ("azcipher-server", "azcipher", "AZCIPHER_"))
        replay.parse_command("azcipher --version", 1, "page.md", config)
        replay.parse_command("curl -fsS http://127.0.0.1:10021/readyz", 1, "page.md", config)
        refused = {
            "azuniverse --version": "only azcipher and curl",
            "curl -fsS http://127.0.0.1:10010/readyz": "port 10020 or 10021",
            "curl http://127.0.0.1:10021/readyz &": "only azcipher runs in the background",
        }
        for command, reason in refused.items():
            with self.subTest(command), self.assertRaisesRegex(replay.ReplayError, reason):
                replay.parse_command(command, 1, "page.md", config)

    def test_announced_ports_map_to_the_listed_ports_and_others_stay(self):
        config = replay.load_config(self.write("replay.toml", PRODUCT_CONFIG))
        normaliser = replay.Normaliser(self.root, "9.8.7", config=config)
        self.assertEqual(normaliser.command(["azcipher", "serve", "--in-memory"]),
                         (["azcipher", "serve", "--in-memory", "--port", "0", "--admin-port", "0"], {10020, 10021}))
        self.assertEqual(normaliser.command(["azcipher", "serve", "--no-admin"])[1], {10020})
        self.assertEqual(normaliser.command(["azcipher", "up"])[1], set())
        normaliser.learn("vault: https://127.0.0.1:41020\nadmin: http://127.0.0.1:41021\nready", {10020, 10021})
        self.assertEqual(normaliser.command(["curl", "http://127.0.0.1:10021/readyz"])[0],
                         ["curl", "http://127.0.0.1:41021/readyz"])
        self.assertEqual(normaliser.actual("Usage: azcipher.exe on :41020 and :41021, metrics on :41099"),
                         ["Usage: azcipher on :10020 and :10021, metrics on :41099"])

    def test_a_config_can_state_azuniverse_own_defaults(self):
        self.assertEqual(replay.load_config(self.write("replay.toml", AZUNIVERSE_CONFIG)), replay.AZUNIVERSE)

    def test_the_product_prefix_is_stripped_from_the_environment(self):
        with mock.patch.dict(os.environ, {"AZCIPHER_AUTH": "off", "AZUNIVERSE_ADMIN_TOKEN": "x"}):
            env = replay.isolated_env(self.root, "AZCIPHER_")
        self.assertNotIn("AZCIPHER_AUTH", env)
        self.assertIn("AZUNIVERSE_ADMIN_TOKEN", env)

    def test_the_repository_config_is_used_without_a_flag(self):
        page_path = self.write("page.md", page("$ azcipher --version"))
        self.assertEqual(self.run_main(str(page_path), "--check")[0], 2)
        self.write("replay.toml", PRODUCT_CONFIG)
        self.assertEqual(self.run_main(str(page_path), "--check"), (0, "1 replayed blocks are valid\n"))

    def test_a_product_page_replays_against_its_host(self):
        self.write("replay.toml", "ready = '^ready$'\n" + PRODUCT_CONFIG)
        page_path = self.write("page.md", page(
            f"$ azcipher -c \"{HOST}\" serve &",
            "vault: https://127.0.0.1:10020",
            "admin: http://127.0.0.1:10021",
            "metrics: http://127.0.0.1:41099",
            "ready",
            "$ azcipher -c \"print('9.8.7 on :41021')\"",
            "[version] on :10021",
        ))
        status, out = self.run_main(str(page_path), "--binary", sys.executable)
        self.assertEqual(status, 0, out)
        self.assertIn("1 of 1 blocks (2 commands) match", out)

    def test_a_host_without_a_ready_line_is_ready_once_it_announced_its_ports(self):
        self.write("replay.toml", AZCIPHER_CONFIG)
        page_path = self.write("page.md", page(
            f"$ azcipher -c \"{QUIET_HOST}\" serve &",
            "azcipher data plane: https://127.0.0.1:10020",
            "azcipher admin: http://127.0.0.1:10021",
            "$ azcipher -c \"print('admin on :41021')\"",
            "admin on :10021",
        ))
        status, out = self.run_main(str(page_path), "--binary", sys.executable)
        self.assertEqual(status, 0, out)
        self.assertIn("1 of 1 blocks (2 commands) match", out)

    def test_readiness_skips_a_listener_turned_off(self):
        config = replay.load_config(self.write("replay.toml", AZCIPHER_CONFIG))
        ready = replay.readiness(config, ["azcipher", "serve", "--no-admin"])
        self.assertFalse(ready("starting"))
        self.assertTrue(ready("azcipher data plane: https://127.0.0.1:41020"))
        ready = replay.readiness(config, ["azcipher", "serve"])
        self.assertFalse(ready("azcipher data plane: https://127.0.0.1:41020"))
        self.assertTrue(ready("azcipher admin: http://127.0.0.1:41021"))
        explicit = replay.load_config(self.write("ready.toml", "ready = '^listening'\n" + AZCIPHER_CONFIG))
        ready = replay.readiness(explicit, ["azcipher", "serve"])
        self.assertFalse(ready("azcipher data plane: https://127.0.0.1:41020"))
        self.assertFalse(ready("azcipher admin: http://127.0.0.1:41021"))
        self.assertTrue(ready("listening"))

    def test_a_relative_binary_runs_from_each_block_directory(self):
        self.write("replay.toml", PRODUCT_CONFIG)
        page_path = self.write("page.md", page("$ azcipher --version", "Python [..]"))
        executable = Path(sys.executable)
        with contextlib.chdir(executable.parent.parent):
            status, out = self.run_main(str(page_path), "--binary", f"{executable.parent.name}/{executable.name}")
        self.assertEqual(status, 0, out)

    def test_windows_program_names_match_in_any_case(self):
        config = replay.load_config(self.write("replay.toml", PRODUCT_CONFIG))
        normaliser = replay.Normaliser(self.root, "9.8.7", config=config)
        self.assertEqual(normaliser.actual("Usage: azcipher.EXE serve\nSee azcipher.exe --help, Azcipher.Exe -V"),
                         ["Usage: azcipher serve", "See azcipher --help, azcipher -V"])

    def test_an_invalid_config_or_missing_binary_exits_2(self):
        page_path = self.write("page.md", page("$ azcipher --version"))
        broken = {
            "unknown key 'programme'": PRODUCT_CONFIG.replace("program =", "programme ="),
            "missing required key 'env_prefix'": PRODUCT_CONFIG.replace('env_prefix = "AZCIPHER_"\n', ""),
            "ports\\[1\\]: unknown key 'admin'": PRODUCT_CONFIG.replace("unless =", "admin ="),
            "ports\\[0\\]: missing required key 'flag'": PRODUCT_CONFIG.replace('flag = "--port"\n', ""),
            "one group": PRODUCT_CONFIG.replace("(\\d+)", "\\d+", 1),
            "ready is not a valid pattern": "ready = '('\n" + PRODUCT_CONFIG,
            "routes\\[0\\]: port must be one of the listed ports":
                PRODUCT_CONFIG + '[[routes]]\nsubcommand = "env"\nflag = "--url"\nport = 10010\n',
        }
        for reason, text in broken.items():
            with self.subTest(reason):
                config = self.write("broken.toml", text)
                status, out = self.run_main(str(page_path), "--config", str(config), "--check")
                self.assertEqual(status, 2, out)
                self.assertRegex(out, reason)
        missing = str(self.root / "no-such-binary")
        default_page = self.write("default.md", page("$ azuniverse --version"))
        product = ["--config", str(self.write("product.toml", PRODUCT_CONFIG))]
        for path, extra in ((default_page, []), (page_path, product)):
            with self.subTest(extra=extra):
                status, out = self.run_main(str(path), "--binary", missing, *extra)
                self.assertEqual(status, 2, out)
                self.assertIn("was not found", out)
        status, out = self.run_main(str(page_path), "--config", str(self.root / "absent.toml"), "--check")
        self.assertEqual(status, 2, out)
        self.assertIn("cannot read", out)


class CleanupTests(unittest.TestCase):
    def test_a_read_only_file_is_removed_without_complaint(self):
        # Git writes object files read-only; Windows refuses to delete those as they are.
        run_dir = Path(tempfile.mkdtemp(prefix="replay-cleanup-"))
        locked = run_dir / "objects" / "ab" / "cdef"
        locked.parent.mkdir(parents=True)
        locked.write_text("x", encoding="utf-8")
        os.chmod(locked, 0o444)
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors):
            replay.remove(run_dir)
        self.assertFalse(run_dir.exists())
        self.assertEqual(errors.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
