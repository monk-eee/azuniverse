# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Replay the documented product commands against the workspace build.

A block is replayed only when the line before its ```console fence is
`<!-- replay -->`. In it, each line starting `$ ` is a command and the lines
after it, up to the next command, are what the page says it prints. A command
ending in ` &` runs in the background until the block ends; its output is what
it prints up to and including the line that makes it ready: `ready` for
Azuniverse, a product's `ready` pattern, or else its last port announcement.
Each block runs in a fresh temporary directory. A host it starts binds
ephemeral loopback ports, and the replay learns them from the lines the host
announces them on; later `curl` and `env` commands reach that host and nothing
else. Expected lines may use `[..]` for any text within a line, and a line of
`...` for any number of lines.

Without a `replay.toml` at the repository root, the program is `azuniverse`
and its `admin:` and `identity:` lines stand for 10010 and 10011. A product's
`replay.toml` names its own program, package, environment prefix and ports
(ADR-0032).

Before comparing, the replay applies only these normalisations:

- the ports the block's host announced become the registered ports they stand for;
- the block's temporary directory becomes `<run>`;
- `<program>.exe`, in any case, becomes `<program>`, so Windows prints what other systems do;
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
import stat
import subprocess
import sys
import tempfile
import threading
import tomllib
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
CONFIG_NAME = "replay.toml"
MARKER = "<!-- replay -->"
FENCE_RE = re.compile(r"^(\s*)(`{3,}|~{3,})\s*([^\s`]*)")
TIMEOUT_SECONDS = 60
OUTPUT_LIMIT = 1 << 20
DURATION_RE = re.compile(r"\b\d+(?:\.\d+)?(?:ns|us|µs|ms|s)\b")
SHELL_SYNTAX_RE = re.compile(r"[|;<>`]|&&|\$\(|\$\{|^\$\w")
LOOPBACK_HOSTS = {"127.0.0.1", "localhost", "::1"}
CURL_FLAGS = {"-s", "-S", "-f", "-sS", "-fsS", "-sSf", "-i", "--silent", "--show-error", "--fail", "--include"}
CURL_FLAGS_WITH_VALUE = {"-H", "--header"}
STRIPPED_ENV = {"RUST_LOG", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "CURL_HOME"}
PROGRAM_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]*$")
FLAG_RE = re.compile(r"^--?[A-Za-z0-9][A-Za-z0-9-]*$")
TOP_KEYS = {"program": True, "package": True, "bin": False, "env_prefix": True, "host_subcommands": False,
            "ports": True, "routes": False, "ready": False}
PORT_KEYS = {"port": True, "announce": True, "flag": True, "unless": False}
ROUTE_KEYS = {"subcommand": True, "flag": True, "port": True}


class ReplayError(Exception):
    pass


@dataclass(frozen=True)
class Port:
    """A listener the replay moves to an ephemeral port and learns from the host's announcement."""

    registered: int
    announce: re.Pattern[str]
    flag: str
    unless: str | None = None


@dataclass(frozen=True)
class Config:
    program: str
    package: str
    bin: str
    env_prefix: str
    ports: tuple[Port, ...]
    host_subcommands: frozenset[str] = frozenset({"serve"})
    # (subcommand, flag, registered port): the flag is given the URL of the block's host.
    routes: tuple[tuple[str, str, int], ...] = ()
    # The line that marks a background host ready. None: ready once it has announced every port it opens.
    ready: re.Pattern[str] | None = None

    @property
    def registered(self) -> tuple[int, ...]:
        return tuple(port.registered for port in self.ports)


AZUNIVERSE = Config(
    program="azuniverse", package="azuniverse", bin="azuniverse", env_prefix="AZUNIVERSE_",
    ports=(Port(10010, re.compile(r"^admin: https?://[^:/]+:(\d+)/?$"), "--admin-port"),
           Port(10011, re.compile(r"^identity: https?://[^:/]+:(\d+)/?$"), "--identity-port", "--no-identity")),
    host_subcommands=frozenset({"serve", "up"}),
    routes=(("env", "--admin-url", 10010),),
    ready=re.compile(r"^ready$"),
)


def load_config(path: Path) -> Config:
    """Reads a product's `replay.toml`, refusing unknown or missing keys."""
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8-sig"))
    except OSError as problem:
        raise ReplayError(f"cannot read {path}: {problem.strerror or problem}") from None
    except tomllib.TOMLDecodeError as problem:
        raise ReplayError(f"{path}: {problem}") from None
    where = str(path)
    check_keys(data, TOP_KEYS, where)
    program = plain_name(data["program"], "program", where)
    if program == "curl":
        raise ReplayError(f"{where}: program cannot be curl")
    subcommands = data.get("host_subcommands", ["serve"])
    if not isinstance(subcommands, list) or not subcommands:
        raise ReplayError(f"{where}: host_subcommands must be a non-empty list of names")
    ports = tuple(load_port(entry, f"{where}: ports[{index}]")
                  for index, entry in enumerate(tables(data, "ports", where, required=True)))
    registered = {port.registered for port in ports}
    if len(registered) != len(ports):
        raise ReplayError(f"{where}: each registered port may be listed once")
    routes = tuple(load_route(entry, f"{where}: routes[{index}]", registered)
                   for index, entry in enumerate(tables(data, "routes", where, required=False)))
    prefix = data["env_prefix"]
    if not isinstance(prefix, str) or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*", prefix):
        raise ReplayError(f"{where}: env_prefix must be a name such as \"AZCIPHER_\"")
    return Config(
        program=program,
        package=plain_name(data["package"], "package", where),
        bin=plain_name(data.get("bin", program), "bin", where),
        env_prefix=prefix.upper(),
        ports=ports,
        host_subcommands=frozenset(plain_name(item, "host_subcommands", where) for item in subcommands),
        routes=routes,
        ready=pattern(data["ready"], "ready", where) if "ready" in data else None,
    )


def tables(data: dict[str, object], key: str, where: str, required: bool) -> list[object]:
    value = data.get(key, [])
    if not isinstance(value, list) or (required and not value):
        raise ReplayError(f"{where}: {key} must be {'a non-empty' if required else 'an'} array of tables ([[{key}]])")
    return value


def pattern(value: object, key: str, where: str) -> re.Pattern[str]:
    if not isinstance(value, str):
        raise ReplayError(f"{where}: {key} must be a pattern string")
    try:
        return re.compile(value)
    except re.error as problem:
        raise ReplayError(f"{where}: {key} is not a valid pattern: {problem}") from None


def load_port(entry: object, where: str) -> Port:
    if not isinstance(entry, dict):
        raise ReplayError(f"{where}: must be a table")
    check_keys(entry, PORT_KEYS, where)
    registered = entry["port"]
    if not isinstance(registered, int) or isinstance(registered, bool) or not 0 < registered < 65536:
        raise ReplayError(f"{where}: port must be a number from 1 to 65535")
    try:
        announce = re.compile(entry["announce"]) if isinstance(entry["announce"], str) else None
    except re.error as problem:
        raise ReplayError(f"{where}: announce is not a valid pattern: {problem}") from None
    if announce is None or announce.groups != 1:
        raise ReplayError(f"{where}: announce must be a pattern with one group that captures the port")
    return Port(registered, announce, cli_flag(entry["flag"], "flag", where),
                cli_flag(entry["unless"], "unless", where) if "unless" in entry else None)


def load_route(entry: object, where: str, registered: set[int]) -> tuple[str, str, int]:
    if not isinstance(entry, dict):
        raise ReplayError(f"{where}: must be a table")
    check_keys(entry, ROUTE_KEYS, where)
    if entry["port"] not in registered:
        raise ReplayError(f"{where}: port must be one of the listed ports")
    return plain_name(entry["subcommand"], "subcommand", where), cli_flag(entry["flag"], "flag", where), entry["port"]


def check_keys(table: dict[str, object], keys: dict[str, bool], where: str) -> None:
    unknown = sorted(set(table) - keys.keys())
    if unknown:
        raise ReplayError(f"{where}: unknown key {unknown[0]!r}; expected one of {', '.join(keys)}")
    missing = [key for key, required in keys.items() if required and key not in table]
    if missing:
        raise ReplayError(f"{where}: missing required key {missing[0]!r}")


def plain_name(value: object, key: str, where: str) -> str:
    if not isinstance(value, str) or not PROGRAM_RE.fullmatch(value):
        raise ReplayError(f"{where}: {key} must be a plain name, not {value!r}")
    return value


def cli_flag(value: object, key: str, where: str) -> str:
    if not isinstance(value, str) or not FLAG_RE.fullmatch(value):
        raise ReplayError(f"{where}: {key} must be a command-line flag such as \"--admin-port\", not {value!r}")
    return value


def configure(path: Path | None, root: Path) -> Config:
    """Returns the explicit configuration, the repository's `replay.toml`, or Azuniverse's own."""
    if path is not None:
        return load_config(path)
    default = root / CONFIG_NAME
    return load_config(default) if default.is_file() else AZUNIVERSE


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


def parse_blocks(text: str, path: str, config: Config = AZUNIVERSE) -> list[Block]:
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
        blocks.append(Block(path, index + 2, parse_commands(body, path, config)))
    return blocks


def parse_commands(body: list[tuple[int, str]], path: str, config: Config = AZUNIVERSE) -> list[Command]:
    commands: list[Command] = []
    for number, line in body:
        if line.startswith("$ "):
            commands.append(parse_command(line[2:], number, path, config))
        elif not commands:
            raise ReplayError(f"{path}:{number}: a replayed block must start with a `$ ` command")
        else:
            commands[-1].expected.append(line.rstrip())
    if not commands:
        raise ReplayError(f"{path}: a replayed block has no commands")
    return commands


def parse_command(text: str, number: int, path: str, config: Config = AZUNIVERSE) -> Command:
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
    if argv[0] == config.program:
        pass
    elif argv[0] == "curl":
        if background:
            raise ReplayError(f"{where}: only {config.program} runs in the background")
        check_curl(argv[1:], where, config.registered)
    else:
        raise ReplayError(f"{where}: only {config.program} and curl are replayed, not {argv[0]!r}")
    return Command(number, argv, background)


def check_curl(args: list[str], where: str, registered: tuple[int, ...] = AZUNIVERSE.registered) -> None:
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
            if port not in registered:
                ports = " or ".join(str(number) for number in registered)
                raise ReplayError(f"{where}: curl may only reach the block's host on port {ports}, not {arg!r}")
            urls += 1
    if urls == 0 or expect_value:
        raise ReplayError(f"{where}: curl needs a loopback URL")


def workspace_version(root: Path) -> str:
    """Returns `[workspace.package]` version, or `[package]` version for a single-crate product."""
    try:
        manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as problem:
        raise ReplayError(f"cannot read {root / 'Cargo.toml'}: {problem}") from None
    for table in (manifest.get("workspace", {}).get("package", {}), manifest.get("package", {})):
        if isinstance(table.get("version"), str):
            return table["version"]
    raise ReplayError("Cargo.toml has no [workspace.package] or [package] version")


@dataclass
class Normaliser:
    run_dir: Path
    version: str
    ports: dict[int, int] = field(default_factory=dict)
    config: Config = AZUNIVERSE

    def command(self, argv: list[str]) -> tuple[list[str], set[int]]:
        """Points a documented command at this block's host.

        Returns the command and the registered ports it asks the host to bind
        ephemerally instead, which the host then announces.
        """
        if argv[0] == "curl":
            return [self.port_in(arg, argv) for arg in argv], set()
        args = list(argv)
        hosts, routes = self.config.host_subcommands, {route[0]: route[1:] for route in self.config.routes}
        subcommand = next((arg for arg in argv[1:] if arg in hosts or arg in routes), "")
        injected = set()
        if subcommand in hosts:
            for port in self.config.ports:
                if not has_flag(argv, port.flag) and not (port.unless and port.unless in argv):
                    args += [port.flag, "0"]
                    injected.add(port.registered)
        if subcommand in routes:
            url_flag, documented = routes[subcommand]
            if not has_flag(argv, url_flag):
                args += [url_flag, f"http://127.0.0.1:{self.port(documented, argv)}"]
        return args, injected

    def port(self, documented: int, argv: list[str]) -> int:
        if documented not in self.ports:
            raise ReplayError(f"`{shlex.join(argv)}` needs a host started earlier in the block "
                              f"that announced port {documented}")
        return self.ports[documented]

    def port_in(self, arg: str, argv: list[str]) -> str:
        for documented in self.config.registered:
            if re.search(rf"(?<=:){documented}\b", arg):
                arg = re.sub(rf"(?<=:){documented}\b", str(self.port(documented, argv)), arg)
        return arg

    def learn(self, announced: str, injected: set[int]) -> None:
        """Records the ephemeral ports the host announced for the listeners the replay moved."""
        for line in announced.splitlines():
            for port in self.config.ports:
                found = port.announce.match(line.strip())
                documented = port.registered
                if found and documented in injected and documented not in self.ports:
                    self.ports[documented] = int(found[1])

    def actual(self, text: str) -> list[str]:
        program = self.config.program
        text = re.sub(re.escape(f"{program}.exe"), program, text.replace("\r\n", "\n"), flags=re.I)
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


def isolated_env(run_dir: Path, prefix: str = AZUNIVERSE.env_prefix) -> dict[str, str]:
    env = {
        key: value for key, value in os.environ.items()
        if key.upper() not in STRIPPED_ENV and not key.upper().startswith(prefix)
    }
    env.update({"NO_PROXY": "*", "no_proxy": "*", "NO_COLOR": "1", "TMPDIR": str(run_dir), "TMP": str(run_dir),
                "TEMP": str(run_dir)})
    for key in ("http_proxy", "https_proxy", "all_proxy"):
        env.pop(key, None)
    return env


class Background:
    """A host started with ` &`, read until it is ready or exits."""

    def __init__(self, argv: list[str], cwd: Path, env: dict[str, str], log: Path):
        self.log = log.open("wb")
        try:
            self.process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                            stdout=subprocess.PIPE, stderr=self.log)
        except OSError as problem:
            self.log.close()
            raise ReplayError(f"cannot start {argv[0]}: {problem}") from None
        self.lines: queue.Queue[str | None] = queue.Queue()
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self) -> None:
        assert self.process.stdout is not None
        for raw in self.process.stdout:
            self.lines.put(raw.decode("utf-8", "replace").rstrip("\r\n"))
        self.lines.put(None)

    def until_ready(self, timeout: float, ready: Callable[[str], bool]) -> tuple[bool, str]:
        """Returns whether the host became ready and what it printed up to and including that line."""
        printed = []
        while True:
            try:
                line = self.lines.get(timeout=timeout)
            except queue.Empty:
                return False, "\n".join(printed + [f"(not ready within {timeout:g}s)"])
            if line is None:
                return False, "\n".join(printed + [f"(exited with {self.process.wait()} before it was ready)"])
            printed.append(line)
            if ready(line):
                return True, "\n".join(printed)

    def stop(self) -> None:
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()
        self.reader.join(timeout=5)
        if not self.reader.is_alive() and self.process.stdout:
            self.process.stdout.close()
        self.log.close()


def readiness(config: Config, argv: list[str]) -> Callable[[str], bool]:
    """Returns the test for the line that makes a background host ready."""
    if config.ready is not None:
        marker = config.ready
        return lambda line: marker.match(line) is not None
    due = {port.registered for port in config.ports if not (port.unless and port.unless in argv)}
    seen: set[int] = set()

    def announced_all(line: str) -> bool:
        seen.update(port.registered for port in config.ports if port.announce.match(line.strip()))
        return due <= seen
    return announced_all


Runner = Callable[[list[str], Path, dict[str, str]], tuple[int, str]]


def run_foreground(argv: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, str]:
    try:
        result = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, timeout=TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        return 124, f"(timed out after {TIMEOUT_SECONDS}s)"
    except OSError as problem:
        raise ReplayError(f"cannot start {argv[0]}: {problem}") from None
    return result.returncode, result.stdout[:OUTPUT_LIMIT].decode("utf-8", "replace")


def resolve(argv: list[str], binary: Path, program: str = AZUNIVERSE.program) -> list[str]:
    if argv[0] == program:
        return [str(binary), *argv[1:]]
    found = shutil.which(argv[0])
    if not found:
        raise ReplayError(f"{argv[0]} is not on PATH")
    return [found, "-q", *argv[1:]]


def replay_block(block: Block, binary: Path, version: str, run: Runner = run_foreground,
                 config: Config = AZUNIVERSE) -> list[str]:
    """Replays one block and returns a unified diff for each mismatching command."""
    failures = []
    run_dir = Path(tempfile.mkdtemp(prefix=f"{config.program}-replay-"))
    background: list[Background] = []
    try:
        normaliser = Normaliser(run_dir, version, config=config)
        env = isolated_env(run_dir, config.env_prefix)
        for command in block.commands:
            documented, injected = normaliser.command(command.argv)
            argv = resolve(documented, binary, config.program)
            if command.background:
                host = Background(argv, run_dir, env, run_dir / f"background-{command.line}.log")
                background.append(host)
                ok, output = host.until_ready(TIMEOUT_SECONDS, readiness(config, command.argv))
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
        remove(run_dir)
    return failures


def remove(run_dir: Path) -> None:
    def report(path: str, problem: object) -> None:
        print(f"replay-docs: could not remove {path}: {problem}", file=sys.stderr)

    def retry(function, path: str, problem: object) -> None:
        # Git writes its object files read-only, and Windows won't delete those.
        try:
            os.chmod(path, stat.S_IWRITE)
            function(path)
        except OSError as again:
            report(path, again)

    # Python 3.12 renamed onerror to onexc; tomllib already needs 3.11.
    if sys.version_info >= (3, 12):
        shutil.rmtree(run_dir, onexc=retry)
    else:
        shutil.rmtree(run_dir, onerror=lambda function, path, info: retry(function, path, info[1]))


def describe(path: str, command: Command, status: int, expected: list[str], actual: list[str]) -> str:
    where = f"{path}:{command.line}"
    diff = difflib.unified_diff(expected, actual, f"{where} (page)", f"{where} (build)", lineterm="")
    body = "\n".join(diff) or "(output matches)"
    return f"{where}: $ {shlex.join(command.argv)}{' &' if command.background else ''}\nexit status {status}\n{body}"


def build(root: Path, config: Config = AZUNIVERSE) -> Path:
    """Builds the workspace host binary with the caller's Cargo settings and returns its path."""
    result = subprocess.run(
        ["cargo", "build", "--locked", "-p", config.package, "--bin", config.bin,
         "--message-format", "json-render-diagnostics"],
        cwd=root, stdout=subprocess.PIPE, text=True, encoding="utf-8",
    )
    if result.returncode:
        raise ReplayError("cargo build failed")
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message["target"]["name"] == config.bin \
                and message.get("executable"):
            return Path(message["executable"])
    raise ReplayError(f"cargo build did not report the {config.bin} executable")


def existing_binary(path: Path) -> Path:
    found = shutil.which(str(path))
    if not found:
        raise ReplayError(f"binary {path} was not found or is not executable")
    # Blocks run in their own temporary directories, so a relative path would no longer resolve.
    return Path(found).resolve()


def collect(root: Path, files: list[Path], config: Config = AZUNIVERSE) -> list[Block]:
    blocks = []
    for path in files:
        name = path.relative_to(root).as_posix() if path.is_relative_to(root) else str(path)
        blocks += parse_blocks(path.read_text(encoding="utf-8"), name, config)
    return blocks


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("files", nargs="*", type=Path, help="Markdown files (default: the repository's docs)")
    parser.add_argument("--binary", type=Path, help="use this product binary instead of building one")
    parser.add_argument("--check", action="store_true", help="only parse and validate the marked blocks")
    parser.add_argument("--repo-root", type=Path, help="the repository to replay (default: this script's)")
    parser.add_argument("--config", type=Path, help=f"the replay configuration (default: <repo-root>/{CONFIG_NAME} "
                                                    "if present, else Azuniverse's own)")
    args = parser.parse_args(argv)
    try:
        root = (args.repo_root or root).resolve()
        config = configure(args.config, root)
        files = [path.resolve() for path in args.files] or markdown_files(root)
        blocks = collect(root, files, config)
        if args.check:
            print(f"{len(blocks)} replayed blocks are valid")
            return 0
        binary = existing_binary(args.binary) if args.binary else build(root, config)
        version = workspace_version(root)
        failures = [replay_block(block, binary, version, config=config) for block in blocks]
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
