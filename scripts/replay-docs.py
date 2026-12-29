# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Replay the documented `azuniverse` commands against the workspace build.

A block is replayed only when the line before its ```console fence is
`<!-- replay -->`. In it, each line starting `$ ` is a command and the lines
after it, up to the next command, are what the page says it prints. A command
ending in ` &` runs in the background until the block ends; its output is what
it prints up to its `ready` line. Each block runs in a fresh temporary
directory. A host it starts binds ephemeral loopback ports, and the replay
learns them from the `admin:` and `identity:` lines the host announces; later
`curl` and `env` commands reach that host and nothing else. Expected lines may
use `[..]` for any text within a line, and a line of `...` for any number of
lines.

Before comparing, the replay applies only these normalisations:

- the ports the block's host announced become the registered ports they stand for (10010, 10011);
- the block's temporary directory becomes `<run>`;
- `azuniverse.exe` becomes `azuniverse`, so Windows prints what other systems do;
- the workspace version from Cargo.toml becomes `[version]`, on both sides;
- a duration such as `12ms` or `1.5s` becomes `[duration]`, on both sides.

Ideas from Azure Double's "Replay demonstrations" factory step (MIT).
"""

from __future__ import annotations

import argparse
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field
import difflib
import json
import os
from pathlib import Path
import queue
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
MARKER = "<!-- replay -->"
FENCE_RE = re.compile(r"^(\s*)(`{3,}|~{3,})\s*([^\s`]*)")
REGISTERED_PORTS = (10010, 10011)
ANNOUNCED_RE = {10010: re.compile(r"^admin: https?://[^:/]+:(\d+)/?$"),
                10011: re.compile(r"^identity: https?://[^:/]+:(\d+)/?$")}
TIMEOUT_SECONDS = 60
OUTPUT_LIMIT = 1 << 20
DURATION_RE = re.compile(r"\b\d+(?:\.\d+)?(?:ns|us|µs|ms|s)\b")
SHELL_SYNTAX_RE = re.compile(r"[|;<>`]|&&|\$\(|\$\{|^\$\w")
LOOPBACK_HOSTS = {"127.0.0.1", "localhost", "::1"}
CURL_FLAGS = {"-s", "-S", "-f", "-sS", "-fsS", "-sSf", "-i", "--silent", "--show-error", "--fail", "--include"}
CURL_FLAGS_WITH_VALUE = {"-H", "--header"}
HOST_SUBCOMMANDS = {"serve", "up"}
ROUTED_SUBCOMMANDS = HOST_SUBCOMMANDS | {"env"}
STRIPPED_ENV_PREFIXES = ("AZUNIVERSE_",)
STRIPPED_ENV = {"RUST_LOG", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "CURL_HOME"}


class ReplayError(Exception):
    pass


@dataclass
class Command:
    line: int
    argv: list[str]
    background: bool
    expected: list[str] = field(default_factory=list)


@dataclass
class Block:
    path: str
    line: int
    commands: list[Command]


def markdown_files(root: Path) -> list[Path]:
    files = set(root.glob("*.md"))
    files.update(root.glob("crates/*/README.md"))
    for folder in ("docs", "examples"):
        files.update((root / folder).glob("**/*.md"))
    return sorted(files)


def parse_blocks(text: str, path: str) -> list[Block]:
    """Returns the marked `console` blocks, refusing a marker on anything else."""
    lines = text.splitlines()
    blocks = []
    for index, line in enumerate(lines):
        if line.strip() != MARKER:
            continue
        fence = FENCE_RE.match(lines[index + 1]) if index + 1 < len(lines) else None
        if not fence or fence[3] != "console":
            raise ReplayError(f"{path}:{index + 1}: {MARKER} must come right before a ```console fence")
        indent, marker = fence[1], fence[2]
        body = []
        for number in range(index + 2, len(lines)):
            closing = FENCE_RE.match(lines[number])
            if closing and closing[2][0] == marker[0] and len(closing[2]) >= len(marker) and not closing[3]:
                break
            body.append((number + 1, lines[number].removeprefix(indent)))
        else:
            raise ReplayError(f"{path}:{index + 2}: the replayed block never closes")
        blocks.append(Block(path, index + 2, parse_commands(body, path)))
    return blocks


def parse_commands(body: list[tuple[int, str]], path: str) -> list[Command]:
    commands: list[Command] = []
    for number, line in body:
        if line.startswith("$ "):
            commands.append(parse_command(line[2:], number, path))
        elif not commands:
            raise ReplayError(f"{path}:{number}: a replayed block must start with a `$ ` command")
        else:
            commands[-1].expected.append(line.rstrip())
    if not commands:
        raise ReplayError(f"{path}: a replayed block has no commands")
    return commands


def parse_command(text: str, number: int, path: str) -> Command:
    where = f"{path}:{number}"
    try:
        argv = shlex.split(text)
    except ValueError as problem:
        raise ReplayError(f"{where}: {problem}") from None
    background = bool(argv) and argv[-1] == "&"
    if background:
        argv.pop()
    for token in argv:
        if SHELL_SYNTAX_RE.search(token) or token == "&":
            raise ReplayError(f"{where}: shell syntax is not replayed: {token!r}")
    if not argv:
        raise ReplayError(f"{where}: empty command")
    if argv[0] == "azuniverse":
        pass
    elif argv[0] == "curl":
        if background:
            raise ReplayError(f"{where}: only azuniverse runs in the background")
        check_curl(argv[1:], where)
    else:
        raise ReplayError(f"{where}: only azuniverse and curl are replayed, not {argv[0]!r}")
    return Command(number, argv, background)


def check_curl(args: list[str], where: str) -> None:
    urls = 0
    expect_value = False
    for arg in args:
        if expect_value:
            expect_value = False
        elif arg in CURL_FLAGS_WITH_VALUE:
            expect_value = True
        elif arg in CURL_FLAGS:
            pass
        elif arg.startswith("-"):
            raise ReplayError(f"{where}: curl flag {arg!r} is not replayed")
        else:
            url = urlsplit(arg)
            if url.scheme not in ("http", "https") or url.hostname not in LOOPBACK_HOSTS:
                raise ReplayError(f"{where}: curl may only reach loopback, not {arg!r}")
            try:
                port = url.port
            except ValueError:
                port = None
            if port not in REGISTERED_PORTS:
                raise ReplayError(f"{where}: curl may only reach the block's host on port 10010 or 10011, not {arg!r}")
            urls += 1
    if urls == 0 or expect_value:
        raise ReplayError(f"{where}: curl needs a loopback URL")


def workspace_version(root: Path) -> str:
    manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
    section = re.search(r"^\[workspace\.package\][ \t]*$(.*?)(?=^\[|\Z)", manifest, re.M | re.S)
    found = section and re.search(r'^version\s*=\s*"([^"]+)"', section[1], re.M)
    if not found:
        raise ReplayError("Cargo.toml has no [workspace.package] version")
    return found[1]


@dataclass
class Normaliser:
    run_dir: Path
    version: str
    ports: dict[int, int] = field(default_factory=dict)

    def command(self, argv: list[str]) -> tuple[list[str], set[int]]:
        """Points a documented command at this block's host.

        Returns the command and the registered ports it asks the host to bind
        ephemerally instead, which the host then announces.
        """
        if argv[0] == "curl":
            return [self.port_in(arg, argv) for arg in argv], set()
        args = list(argv)
        subcommand = next((arg for arg in argv[1:] if arg in ROUTED_SUBCOMMANDS), "")
        injected = set()
        if subcommand in HOST_SUBCOMMANDS:
            if not has_flag(argv, "--admin-port"):
                args += ["--admin-port", "0"]
                injected.add(REGISTERED_PORTS[0])
            if not has_flag(argv, "--identity-port") and "--no-identity" not in argv:
                args += ["--identity-port", "0"]
                injected.add(REGISTERED_PORTS[1])
        if subcommand == "env" and not has_flag(argv, "--admin-url"):
            args += ["--admin-url", f"http://127.0.0.1:{self.port(REGISTERED_PORTS[0], argv)}"]
        return args, injected

    def port(self, documented: int, argv: list[str]) -> int:
        if documented not in self.ports:
            raise ReplayError(f"`{shlex.join(argv)}` needs a host started earlier in the block "
                              f"that announced port {documented}")
        return self.ports[documented]

    def port_in(self, arg: str, argv: list[str]) -> str:
        for documented in REGISTERED_PORTS:
            if re.search(rf"(?<=:){documented}\b", arg):
                arg = re.sub(rf"(?<=:){documented}\b", str(self.port(documented, argv)), arg)
        return arg

    def learn(self, announced: str, injected: set[int]) -> None:
        """Records the ephemeral ports the host announced for the listeners the replay moved."""
        for line in announced.splitlines():
            for documented, pattern in ANNOUNCED_RE.items():
                found = pattern.match(line.strip())
                if found and documented in injected and documented not in self.ports:
                    self.ports[documented] = int(found[1])

    def actual(self, text: str) -> list[str]:
        text = text.replace("\r\n", "\n").replace("azuniverse.exe", "azuniverse")
        for path in sorted(self.run_paths(), key=len, reverse=True):
            text = text.replace(path, "<run>")
        text = re.sub(r"<run>[^\s'\"]*", lambda found: re.sub(r"\\+", "/", found[0]), text)
        for documented, actual in self.ports.items():
            text = re.sub(rf"(?<=:){actual}\b", str(documented), text)
        lines = [self.shared(line).rstrip() for line in text.split("\n")]
        while lines and not lines[-1]:
            lines.pop()
        return lines

    def expected(self, lines: Iterable[str]) -> list[str]:
        return [self.shared(line) for line in lines]

    def shared(self, line: str) -> str:
        version = rf"(?<![\w.]){re.escape(self.version)}(?!\.?\d)"
        return DURATION_RE.sub("[duration]", re.sub(version, "[version]", line))

    def run_paths(self) -> set[str]:
        paths = {str(self.run_dir), str(self.run_dir.resolve())}
        return paths | {path.replace("\\", "/") for path in paths} | {path.replace("\\", "\\\\") for path in paths}


def has_flag(argv: list[str], flag: str) -> bool:
    return any(arg == flag or arg.startswith(flag + "=") for arg in argv)


def matches(expected: list[str], actual: list[str]) -> bool:
    while actual and actual[-1] == "":
        actual = actual[:-1]
    while expected and expected[-1] == "":
        expected = expected[:-1]
    parts = []
    for line in expected:
        if line == "...":
            parts.append(r"(?:[^\n]*\n)*?")
        else:
            parts.append(re.escape(line).replace(re.escape("[..]"), "[^\n]*") + "\n")
    return re.fullmatch("".join(parts), "".join(line + "\n" for line in actual)) is not None


def isolated_env(run_dir: Path) -> dict[str, str]:
    env = {
        key: value for key, value in os.environ.items()
        if key.upper() not in STRIPPED_ENV and not key.upper().startswith(STRIPPED_ENV_PREFIXES)
    }
    env.update({"NO_PROXY": "*", "no_proxy": "*", "NO_COLOR": "1", "TMPDIR": str(run_dir), "TMP": str(run_dir),
                "TEMP": str(run_dir)})
    for key in ("http_proxy", "https_proxy", "all_proxy"):
        env.pop(key, None)
    return env


class Background:
    """A host started with ` &`, read until it prints `ready` or exits."""

    def __init__(self, argv: list[str], cwd: Path, env: dict[str, str], log: Path):
        self.log = log.open("wb")
        self.process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, stderr=self.log)
        self.lines: queue.Queue[str | None] = queue.Queue()
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self) -> None:
        assert self.process.stdout is not None
        for raw in self.process.stdout:
            self.lines.put(raw.decode("utf-8", "replace").rstrip("\r\n"))
        self.lines.put(None)

    def until_ready(self, timeout: float) -> tuple[bool, str]:
        printed = []
        while True:
            try:
                line = self.lines.get(timeout=timeout)
            except queue.Empty:
                return False, "\n".join(printed + [f"(no `ready` within {timeout:g}s)"])
            if line is None:
                return False, "\n".join(printed + [f"(exited with {self.process.wait()} before `ready`)"])
            printed.append(line)
            if line == "ready":
                return True, "\n".join(printed)

    def stop(self) -> None:
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()
        self.reader.join(timeout=5)
        if not self.reader.is_alive() and self.process.stdout:
            self.process.stdout.close()
        self.log.close()


Runner = Callable[[list[str], Path, dict[str, str]], tuple[int, str]]


def run_foreground(argv: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, str]:
    try:
        result = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        return 124, f"(timed out after {TIMEOUT_SECONDS}s)"
    return result.returncode, result.stdout[:OUTPUT_LIMIT].decode("utf-8", "replace")


def resolve(argv: list[str], binary: Path) -> list[str]:
    if argv[0] == "azuniverse":
        return [str(binary), *argv[1:]]
    found = shutil.which(argv[0])
    if not found:
        raise ReplayError(f"{argv[0]} is not on PATH")
    return [found, "-q", *argv[1:]]


def replay_block(block: Block, binary: Path, version: str, run: Runner = run_foreground) -> list[str]:
    """Replays one block and returns a unified diff for each mismatching command."""
    failures = []
    run_dir = Path(tempfile.mkdtemp(prefix="azuniverse-replay-"))
    background: list[Background] = []
    try:
        normaliser = Normaliser(run_dir, version)
        env = isolated_env(run_dir)
        for command in block.commands:
            documented, injected = normaliser.command(command.argv)
            argv = resolve(documented, binary)
            if command.background:
                host = Background(argv, run_dir, env, run_dir / f"background-{command.line}.log")
                background.append(host)
                ok, output = host.until_ready(TIMEOUT_SECONDS)
                status = 0 if ok else 1
                if ok:
                    normaliser.learn(output, injected)
                    missing = injected - normaliser.ports.keys()
                    if missing:
                        status = 1
                        output += "".join(f"\n(did not announce the port for {port})" for port in sorted(missing))
            else:
                status, output = run(argv, run_dir, env)
            actual = normaliser.actual(output)
            expected = normaliser.expected(command.expected)
            if status != 0 or not matches(expected, actual):
                failures.append(describe(block.path, command, status, expected, actual))
            if status != 0:
                break
    finally:
        for host in background:
            host.stop()
        shutil.rmtree(run_dir, onexc=lambda _function, path, problem: print(
            f"replay-docs: could not remove {path}: {problem}", file=sys.stderr))
    return failures


def describe(path: str, command: Command, status: int, expected: list[str], actual: list[str]) -> str:
    where = f"{path}:{command.line}"
    diff = difflib.unified_diff(expected, actual, f"{where} (page)", f"{where} (build)", lineterm="")
    body = "\n".join(diff) or "(output matches)"
    return f"{where}: $ {shlex.join(command.argv)}{' &' if command.background else ''}\nexit status {status}\n{body}"


def build(root: Path) -> Path:
    """Builds the workspace host binary with the caller's Cargo settings and returns its path."""
    result = subprocess.run(
        ["cargo", "build", "--locked", "-p", "azuniverse", "--bin", "azuniverse",
         "--message-format", "json-render-diagnostics"],
        cwd=root, stdout=subprocess.PIPE, text=True, encoding="utf-8",
    )
    if result.returncode:
        raise ReplayError("cargo build failed")
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message["target"]["name"] == "azuniverse" \
                and message.get("executable"):
            return Path(message["executable"])
    raise ReplayError("cargo build did not report the azuniverse executable")


def collect(root: Path, files: list[Path]) -> list[Block]:
    blocks = []
    for path in files:
        name = path.relative_to(root).as_posix() if path.is_relative_to(root) else str(path)
        blocks += parse_blocks(path.read_text(encoding="utf-8"), name)
    return blocks


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("files", nargs="*", type=Path, help="Markdown files (default: the repository's docs)")
    parser.add_argument("--binary", type=Path, help="use this azuniverse binary instead of building one")
    parser.add_argument("--check", action="store_true", help="only parse and validate the marked blocks")
    args = parser.parse_args(argv)
    try:
        files = [path.resolve() for path in args.files] or markdown_files(root)
        blocks = collect(root, files)
        if args.check:
            print(f"{len(blocks)} replayed blocks are valid")
            return 0
        binary = args.binary or build(root)
        version = workspace_version(root)
        failures = [replay_block(block, binary, version) for block in blocks]
    except ReplayError as problem:
        print(f"replay-docs: {problem}", file=sys.stderr)
        return 2
    for failure in (diff for block in failures for diff in block):
        print(failure, end="\n\n")
    failed = sum(1 for block in failures if block)
    commands = sum(len(block.commands) for block in blocks)
    print(f"{len(blocks) - failed} of {len(blocks)} blocks ({commands} commands) match the build")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
