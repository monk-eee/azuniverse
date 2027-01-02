# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Rebuild docs/family.toml from GitHub releases, tagged manifests, crates.io, the Homebrew tap and GHCR.

This is the only online step for the family table. It keeps each product's
hand-written `title`, `crate`, `manifest`, `service`, `surface` and `ports` (and every
field of a `planned` product) and every `[[tested]]` entry, and replaces the release,
availability and pin fields. Then regenerate the README table and versioned pages with
`cargo test -p azuniverse --test family_table -- --ignored`.

Set GH_TOKEN or GITHUB_TOKEN to avoid GitHub's anonymous rate limit.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tomllib
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parent.parent
FAMILY = ROOT / "docs" / "family.toml"
OWNER = "monk-eee"
USER_AGENT = "azuniverse-refresh-family (https://github.com/monk-eee/azuniverse)"
PREFIX = "azuniverse-"
DEPENDENCY_TABLES = ("dependencies", "build-dependencies")
DEV_TABLE = "dev-dependencies"
HEADER = """\
# The `az*` family table in README.md is rendered from this file.
# `uv run scripts/refresh-family.py` rewrites the release, availability and pin
# fields from GitHub, crates.io, the Homebrew tap and GHCR; it keeps `title`, `crate`, `manifest`, `service`, `surface` and `ports`.
# `crate` names the crates.io package when it differs from `name`, and `manifest` the
# Cargo.toml that holds its Azuniverse requirements when that is not the root one.
# An `unreleased` product has no tagged release yet: the table shows its `main_pins`,
# and the refresh fails once a release exists so that the flag is removed.
# `cargo test -p azuniverse --test family_table` fails when README.md differs, and
# `cargo test -p azuniverse --test family_table -- --ignored` rewrites the table.
#
# `pins` and `dev_pins` are the direct Azuniverse requirements in the product's
# manifests at its latest release tag; `main_pins` and `main_dev_pins` appear only
# when the product's `main` branch requires something different.
#
# The same test checks that the pages it lists name each product's `release`, in
# links, images, actions and prose such as "Azbus 0.2.1"; `--ignored` rewrites
# them. A `[[tested]]` entry keeps a version a page names on purpose, such as the
# release a test was run with; `why` says why. The refresh keeps these entries.
"""


class RefreshError(Exception):
    def __init__(self, message: str, *, status: int | None = None):
        super().__init__(message)
        self.status = status


def request(url: str, *, method: str = "GET", headers: dict[str, str] | None = None) -> bytes:
    all_headers = {"User-Agent": USER_AGENT, **(headers or {})}
    req = urllib.request.Request(url, method=method, headers=all_headers)
    try:
        with urllib.request.urlopen(req, timeout=30) as response:
            return response.read(4 * 1024 * 1024)
    except urllib.error.HTTPError as error:
        raise RefreshError(f"{method} {url}: HTTP {error.code}", status=error.code) from error
    except urllib.error.URLError as error:
        raise RefreshError(f"{method} {url}: {error.reason}") from error


def exists(url: str, headers: dict[str, str]) -> bool:
    try:
        request(url, method="HEAD", headers=headers)
    except RefreshError as error:
        if error.status == 404:
            return False
        raise
    return True


def github(path: str) -> object:
    headers = {"Accept": "application/vnd.github+json"}
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    return json.loads(request(f"https://api.github.com/{path}", headers=headers))


def raw(repo: str, ref: str, path: str) -> str:
    return request(f"https://raw.githubusercontent.com/{OWNER}/{repo}/{ref}/{path}").decode("utf-8")


def member_paths(repo: str, ref: str, root: dict, base: str = "") -> list[str]:
    paths: list[str] = []
    for member in root.get("workspace", {}).get("members", []):
        if member in (".", ""):
            continue
        if member.endswith("/*"):
            parent = base + member[:-2]
            listing = github(f"repos/{OWNER}/{repo}/contents/{parent}?ref={ref}")
            if not isinstance(listing, list):
                raise RefreshError(f"{repo}@{ref}: cannot list {parent}")
            paths += [f"{parent}/{entry['name']}" for entry in listing if entry.get("type") == "dir"]
        elif "*" in member:
            raise RefreshError(f"{repo}@{ref}: unsupported member pattern {member!r}")
        else:
            paths.append(base + member)
    return paths


def manifests(repo: str, ref: str, manifest: str = "Cargo.toml") -> list[dict]:
    root = tomllib.loads(raw(repo, ref, manifest))
    found = [root]
    for path in member_paths(repo, ref, root, manifest.removesuffix("Cargo.toml")):
        found.append(tomllib.loads(raw(repo, ref, f"{path}/Cargo.toml")))
    return found


def dependency_tables(manifest: dict) -> list[tuple[bool, dict]]:
    tables = [(False, manifest.get(name, {})) for name in DEPENDENCY_TABLES]
    tables.append((True, manifest.get(DEV_TABLE, {})))
    for target in manifest.get("target", {}).values():
        tables += [(False, target.get(name, {})) for name in DEPENDENCY_TABLES]
        tables.append((True, target.get(DEV_TABLE, {})))
    return tables


def requirement(name: str, spec: object, workspace: dict) -> str:
    if isinstance(spec, str):
        return spec
    if isinstance(spec, dict):
        if spec.get("workspace") is True:
            return requirement(name, workspace.get(name), {})
        if isinstance(spec.get("version"), str):
            return spec["version"]
    raise RefreshError(f"{name}: no version requirement in {spec!r}")


def classify(found: list[dict]) -> tuple[dict[str, str], dict[str, str]]:
    """Split the Azuniverse requirements into normal and dev-only ones."""
    workspace = found[0].get("workspace", {}).get("dependencies", {})
    normal: dict[str, str] = {}
    dev: dict[str, str] = {}
    for manifest in found:
        for is_dev, table in dependency_tables(manifest):
            for name, spec in table.items():
                inherited = workspace.get(name) if isinstance(spec, dict) and spec.get("workspace") else spec
                package = inherited.get("package", name) if isinstance(inherited, dict) else name
                if isinstance(spec, dict):
                    package = spec.get("package", package)
                if not package.startswith(PREFIX):
                    continue
                short = package[len(PREFIX):]
                version = requirement(name, spec, workspace)
                target = dev if is_dev else normal
                if target.get(short, version) != version:
                    raise RefreshError(f"{short}: conflicting requirements {target[short]} and {version}")
                target[short] = version
    for name in normal.keys() & dev.keys():
        if normal[name] != dev[name]:
            raise RefreshError(f"{name}: production requirement {normal[name]} differs from dev {dev[name]}")
        del dev[name]
    return dict(sorted(normal.items())), dict(sorted(dev.items()))


def latest_release(repo: str) -> tuple[str, list[str]]:
    release = github(f"repos/{OWNER}/{repo}/releases/latest")
    if not isinstance(release, dict) or not str(release.get("tag_name", "")).startswith("v"):
        raise RefreshError(f"{repo}: no tagged release", status=404)
    return release["tag_name"], [asset["name"] for asset in release.get("assets", [])]


def native_archives(name: str, version: str, assets: list[str]) -> int:
    prefix = f"{name}-{version}-"
    return sum(
        1
        for asset in assets
        if asset.startswith(prefix)
        and asset.endswith((".tar.gz", ".zip"))
        and "-src" not in asset
        and "source" not in asset
    )


def on_crates_io(name: str, version: str) -> bool:
    try:
        data = json.loads(request(f"https://crates.io/api/v1/crates/{name}"))
    except RefreshError as error:
        if error.status == 404:
            return False
        raise
    return any(entry.get("num") == version and not entry.get("yanked") for entry in data.get("versions", []))


def on_ghcr(name: str, version: str) -> bool:
    scope = f"repository:{OWNER}/{name}:pull"
    token = json.loads(request(f"https://ghcr.io/token?scope={scope}"))["token"]
    accept = ", ".join(
        (
            "application/vnd.oci.image.index.v1+json",
            "application/vnd.oci.image.manifest.v1+json",
            "application/vnd.docker.distribution.manifest.list.v2+json",
            "application/vnd.docker.distribution.manifest.v2+json",
        )
    )
    headers = {"Authorization": f"Bearer {token}", "Accept": accept}
    return exists(f"https://ghcr.io/v2/{OWNER}/{name}/manifests/{version}", headers)


def formula_version(formula: str) -> str | None:
    """The release a Homebrew formula installs, from its explicit `version` or download URLs."""
    for line in formula.splitlines():
        line = line.strip()
        if line.startswith('version "'):
            return line.split('"')[1]
    marker = "/releases/download/v"
    versions = {line.split(marker, 1)[1].split("/", 1)[0] for line in formula.splitlines() if marker in line}
    return versions.pop() if len(versions) == 1 else None


def on_homebrew(name: str, version: str) -> bool:
    try:
        formula = raw("homebrew-tap", "main", f"Formula/{name}.rb")
    except RefreshError as error:
        if error.status == 404:
            return False
        raise
    return formula_version(formula) == version


def refresh_platform(platform: dict) -> dict:
    repo = platform["repo"]
    tag, assets = latest_release(repo)
    version = tag[1:]
    main = tomllib.loads(raw(repo, "main", "Cargo.toml"))
    members = [
        manifest["package"]["name"] for manifest in manifests(repo, tag) if "package" in manifest
    ]
    return {key: platform[key] for key in ("repo", "service", "surface", "ports")} | {
        "release": version,
        "main": main["workspace"]["package"]["version"],
        "packages": len(members),
        "crates_io": sum(on_crates_io(member, version) for member in members),
        "archives": native_archives(repo, version, assets),
        "homebrew": on_homebrew(repo, version),
        "image": on_ghcr(repo, version),
    }


def refresh_product(product: dict) -> dict:
    name = product["name"]
    if product.get("planned"):
        return product
    manifest = product.get("manifest", "Cargo.toml")
    kept = ("name", "title", "crate", "manifest", "service", "surface", "ports")
    refreshed = {key: product[key] for key in kept if key in product}
    main_pins, main_dev_pins = classify(manifests(name, "main", manifest))
    if product.get("unreleased"):
        try:
            tag, _ = latest_release(name)
        except RefreshError as error:
            if error.status != 404:
                raise
            return refreshed | {"unreleased": True, "main_pins": main_pins, "main_dev_pins": main_dev_pins}
        raise RefreshError(f"{name} has released {tag}: remove `unreleased` from docs/family.toml")
    tag, assets = latest_release(name)
    version = tag[1:]
    pins, dev_pins = classify(manifests(name, tag, manifest))
    refreshed |= {
        "release": version,
        "crates_io": on_crates_io(product.get("crate", name), version),
        "archives": native_archives(name, version, assets),
        "homebrew": on_homebrew(name, version),
        "image": on_ghcr(name, version),
        "pins": pins,
        "dev_pins": dev_pins,
    }
    if (main_pins, main_dev_pins) != (pins, dev_pins):
        refreshed |= {"main_pins": main_pins, "main_dev_pins": main_dev_pins}
    return refreshed


def toml_value(value: object) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, dict):
        return "{ " + ", ".join(f"{key} = {toml_value(item)}" for key, item in value.items()) + " }" if value else "{}"
    raise RefreshError(f"cannot write {value!r} as TOML")


def render(data: dict) -> str:
    lines = [HEADER, "[platform]"]
    lines += [f"{key} = {toml_value(value)}" for key, value in data["platform"].items()]
    for product in data["product"]:
        lines += ["", "[[product]]"]
        lines += [f"{key} = {toml_value(value)}" for key, value in product.items()]
    for entry in data.get("tested", []):
        lines += ["", "[[tested]]"]
        lines += [f"{key} = {toml_value(value)}" for key, value in entry.items()]
    return "\n".join(lines) + "\n"


def main() -> int:
    data = tomllib.loads(FAMILY.read_text(encoding="utf-8"))
    try:
        refreshed = {
            "platform": refresh_platform(data["platform"]),
            "product": [refresh_product(product) for product in data["product"]],
        }
        if "tested" in data:
            refreshed["tested"] = data["tested"]
    except (RefreshError, KeyError) as error:
        print(f"refresh-family: {error}", file=sys.stderr)
        return 1
    text = render(refreshed)
    if tomllib.loads(text) != refreshed:
        print("refresh-family: generated TOML does not round-trip", file=sys.stderr)
        return 1
    FAMILY.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {FAMILY.relative_to(ROOT)}; now run:")
    print("  cargo test -p azuniverse --test family_table -- --ignored")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
