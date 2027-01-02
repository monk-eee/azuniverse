#!/usr/bin/env python3
"""Try the documented instructions with the released products they name (Linux, Docker, gh).

Uses only public downloads and local servers. Subcommands:

  links             every documented link to a product's tag exists
  install DIR       download, verify and unpack the documented versions and the latest host
  services          start the README's CI service containers and wait as it says
  workbench         run the README's `up` command and open both products in the Workbench, with a
                    host built from this checkout when its source differs from the latest release
"""

from __future__ import annotations

import argparse
from collections.abc import Iterator
import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
DOCS = ("README.md", "crates/azuniverse/README.md", "docs/local-stack.md", "examples/git-explorer/README.md")
TARGET = "x86_64-unknown-linux-gnu.tar.gz"
HOST_SOURCES = ("Cargo.toml", "Cargo.lock", "crates")


class DocsError(Exception):
    pass


def read(name: str) -> str:
    return (ROOT / name).read_text(encoding="utf-8")


def gh(*args: str) -> str:
    result = subprocess.run(["gh", *args], capture_output=True, text=True)
    if result.returncode:
        raise DocsError(f"gh {' '.join(args)}: {result.stderr.strip()}")
    return result.stdout


def documented_versions(readme: str) -> dict[str, str]:
    found = re.findall(r"\[Az\w+ (\d+\.\d+\.\d+)\]\(https://github\.com/monk-eee/(\w+)/blob/v\1/Cargo\.toml\)", readme)
    versions = {product: version for version, product in found}
    if len(versions) != 6:
        raise DocsError(f"expected six products in the README's list of versions, found {versions}")
    return versions


def tag_links(text: str) -> set[tuple[str, str, str]]:
    return set(re.findall(r"github\.com/monk-eee/(\w+)/(?:blob|tree|releases/tag)/(v\d+\.\d+\.\d+)/?([^\s)#\"]*)", text))


def ci_example(readme: str) -> tuple[list[dict], str]:
    """The GitHub Actions example's service containers and the script that waits for them."""
    match = re.search(r"### GitHub Actions \(multi-service.*?```yaml\n(.*?)```", readme, re.S)
    if not match:
        raise DocsError("the README has no multi-service GitHub Actions example")
    example = match[1]
    services = []
    for name, body in re.findall(r"^      (\w+):\n((?:        .*\n)+)", example.split("    steps:\n")[0], re.M):
        services.append({
            "name": name,
            "image": re.search(r"image: (\S+)", body)[1],
            "ports": re.findall(r"\d+:\d+", re.search(r"ports: \[(.*)\]", body)[1]),
            "env": {key: value.strip('"') for key, value in re.findall(r"^          (\w+): (.+)$", body, re.M)},
        })
    wait = re.search(r"- name: Wait for emulators\n        run: \|\n((?:          .*\n)+)", example)
    if len(services) < 2 or not wait:
        raise DocsError("the README's GitHub Actions example has an unexpected layout")
    return services, textwrap.dedent(wait[1])


TOKEN_VARIABLE = "AZUNIVERSE_ADMIN_TOKEN_FILE"


def workbench_block(readme: str) -> str:
    """The README's code block that shares the host's admin token and starts the Workbench stack."""
    blocks = [block for block in re.findall(r"^```sh\n(.*?)^```", readme, re.S | re.M)
              if re.search(rf"^export {TOKEN_VARIABLE}=\S+$", block, re.M)]
    if len(blocks) != 1:
        raise DocsError(f"expected one README block that exports {TOKEN_VARIABLE}, found {len(blocks)}")
    return blocks[0]


def workbench_host(readme: str) -> str:
    """The `up` command the README's Workbench block runs, after it shares the admin token."""
    hosts = re.findall(r"^azuniverse up .+$", workbench_block(readme), re.M)
    if len(hosts) != 1:
        raise DocsError(f"expected one `azuniverse up` command in the README's Workbench commands, found {hosts}")
    return hosts[0]


def links() -> None:
    missing = []
    found = set().union(*(tag_links(read(name)) for name in DOCS))
    for product, tag, path in sorted(found):
        try:
            gh("api", "--silent", f"repos/monk-eee/{product}/contents/{path}?ref={tag}")
        except DocsError:
            missing.append(f"{product} {tag} {path}")
    if missing:
        raise DocsError(f"these documented links don't exist: {missing}")
    print(f"{len(found)} links to product tags exist")


def latest_host() -> str:
    return json.loads(gh("api", "repos/monk-eee/azuniverse/releases/latest"))["tag_name"].removeprefix("v")


def git(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["git", "-C", str(ROOT), *args], capture_output=True, text=True)


def host_changed_since(tag: str) -> bool:
    """Whether the host's source in this checkout differs from the release `tag`."""
    fetched = git("fetch", "--quiet", "--no-tags", "--depth=1", "origin", f"refs/tags/{tag}:refs/tags/{tag}")
    if fetched.returncode and git("rev-parse", "--verify", "--quiet", f"{tag}^{{commit}}").returncode:
        raise DocsError(f"can't fetch {tag}: {fetched.stderr.strip()}")
    diff = git("diff", "--quiet", tag, "HEAD", "--", *HOST_SOURCES)
    if diff.returncode not in (0, 1):
        raise DocsError(f"can't compare the host's source with {tag}: {diff.stderr.strip()}")
    return diff.returncode == 1


def build_host() -> Path:
    """Builds the host from this checkout and returns the folder that holds it."""
    command = ["cargo", "build", "--locked", "-p", "azuniverse", "--bin", "azuniverse"]
    if subprocess.run(command, cwd=ROOT).returncode:
        raise DocsError("can't build the host from this checkout")
    return Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"), "debug")


def install(directory: Path) -> None:
    directory.mkdir(parents=True)
    host = latest_host()
    for product, version in {"azuniverse": host, **documented_versions(read("README.md"))}.items():
        name = f"{product}-{version}-{TARGET}"
        download = directory / "downloads"
        gh("release", "download", f"v{version}", "--repo", f"monk-eee/{product}", "--dir", str(download),
           "--pattern", name, "--pattern", "SHA256SUMS", "--clobber")
        data = (download / name).read_bytes()
        if f"{hashlib.sha256(data).hexdigest()}  {name}" not in (download / "SHA256SUMS").read_text().splitlines():
            raise DocsError(f"{name} doesn't match its SHA256SUMS")
        with tarfile.open(download / name) as archive:
            member = next((m for m in archive if m.isfile() and Path(m.name).name == product), None)
            if member is None:
                raise DocsError(f"{name} has no {product} program")
            (directory / product).write_bytes(archive.extractfile(member).read())
        (directory / product).chmod(0o755)
        shown = subprocess.run([directory / product, "--version"], capture_output=True, text=True, check=True,
                               env={"PATH": os.environ["PATH"]}).stdout
        if version not in shown.split():
            raise DocsError(f"{product} {version} says it is {shown.strip()}")
        print(shown.splitlines()[0], flush=True)


@contextlib.contextmanager
def containers(specs: list[dict]) -> Iterator[None]:
    names = []
    try:
        for spec in specs:
            name = f"docs-{spec['name']}"
            env = [part for key, value in spec["env"].items() for part in ("--env", f"{key}={value}")]
            ports = [part for port in spec["ports"] for part in ("--publish", f"127.0.0.1:{port}")]
            names.append(name)
            if subprocess.run(["docker", "run", "--detach", "--name", name, *env, *ports, spec["image"]],
                              stdout=subprocess.DEVNULL).returncode:
                raise DocsError(f"can't start {spec['image']}")
        yield
    except BaseException:
        for name in names:
            print(f"--- {name}", flush=True)
            subprocess.run(["docker", "logs", "--tail", "30", name], check=False)
        raise
    finally:
        for name in names:
            subprocess.run(["docker", "rm", "--force", name], check=False, stdout=subprocess.DEVNULL)


def services() -> None:
    specs, wait = ci_example(read("README.md"))
    with containers(specs):
        # GitHub waits for each image's health check before the first step.
        for spec in specs:
            status = ""
            for _ in range(60):
                status = subprocess.run(["docker", "inspect", "--format", "{{.State.Health.Status}}", f"docs-{spec['name']}"],
                                        capture_output=True, text=True, check=True).stdout.strip()
                if status == "healthy":
                    break
                time.sleep(1)
            else:
                raise DocsError(f"{spec['image']} is {status}, not healthy")
        if subprocess.run(["bash", "-e", "-c", wait]).returncode:
            raise DocsError("the README's CI example can't reach its services")
    print(f"the README's CI services answer: {', '.join(spec['image'] for spec in specs)}")


def status_of(url: str, token: str | None = None) -> int | str:
    headers = {"x-azuniverse-ui": "1"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=5) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code
    except OSError as error:
        return str(error)


def start(command: str, extra_env: dict[str, str] | None = None) -> subprocess.Popen:
    """Starts `NAME=value program arguments`, as a shell would."""
    words, env = shlex.split(command), {**os.environ, **(extra_env or {})}
    while "=" in words[0]:
        name, value = words.pop(0).split("=", 1)
        env[name] = value
    return subprocess.Popen(words, env=env)


def workbench() -> None:
    readme = read("README.md")
    host = workbench_host(readme)
    explore = "http://127.0.0.1:10010/ui/api/explore"
    pages = {"Key Vault": f"{explore}/azcipher/secrets?api-version=7.4", "Registry": f"{explore}/azcrate/v2/_catalog"}
    registry = {"name": "registry", "image": "registry:3.0.0", "ports": ["5000:5000"], "env": {}}
    env = {}
    release = f"v{latest_host()}"
    if host_changed_since(release):
        # The README documents this commit's host, which may do more than the release.
        print(f"the host's source differs from {release}, so the Workbench runs a host built from this checkout",
              flush=True)
        env["PATH"] = f"{build_host()}{os.pathsep}{os.environ['PATH']}"
    processes = []
    with tempfile.TemporaryDirectory() as directory, containers([registry]):
        # What the README's `umask 077` and `openssl rand -hex 32` create.
        token = secrets.token_hex(32)
        token_file = Path(directory, "azuniverse-admin-token")
        token_file.touch(mode=0o600)
        token_file.write_text(token, encoding="ascii")
        env[TOKEN_VARIABLE] = str(token_file)
        try:
            processes.append(start(host, env))
            wait_for("http://127.0.0.1:10010/readyz")
            for page, url in pages.items():
                wait_for(url, f"the Workbench's {page} page", token)
        finally:
            for process in reversed(processes):
                process.terminate()
            for process in processes:
                process.wait(timeout=20)
    print("the README's Workbench commands work")


def wait_for(url: str, what: str = "azuniverse", token: str | None = None) -> None:
    status: int | str = ""
    for _ in range(30):
        status = status_of(url, token)
        if status == 200:
            return
        time.sleep(1)
    raise DocsError(f"{what} doesn't load: {status}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("check", choices=["links", "install", "services", "workbench"])
    parser.add_argument("directory", type=Path, nargs="?")
    args = parser.parse_args()
    if (args.check == "install") != (args.directory is not None):
        parser.error("only `install` takes a directory, and it needs one")
    try:
        if args.check == "install":
            install(args.directory)
        else:
            {"links": links, "services": services, "workbench": workbench}[args.check]()
    except (DocsError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"docs: {error}")


if __name__ == "__main__":
    main()
