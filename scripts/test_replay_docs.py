"""Check the docs replay offline, with stand-in programs instead of the host."""

from __future__ import annotations

import contextlib
import importlib.util
import io
from pathlib import Path
import sys
import tempfile
import unittest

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


if __name__ == "__main__":
    unittest.main()
