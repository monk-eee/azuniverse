#!/usr/bin/env python3
"""Fetch the release bundle that a successful preview of this commit built and tested."""

from __future__ import annotations

import argparse
from collections.abc import Callable
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import zipfile

if __package__:
    from . import homebrew, release
else:
    import homebrew
    import release

WORKFLOW = ".github/workflows/release.yml"
BUNDLE = "release-preview"
IMAGE = "image-candidate"
IMAGE_FILE = "azuniverse.oci.tar"


def gh(path: str) -> bytes:
    return subprocess.run(["gh", "api", path], check=True, stdout=subprocess.PIPE).stdout


def find_run(api: Callable[[str], bytes], repository: str, commit: str) -> dict:
    query = f"event=workflow_dispatch&status=success&head_sha={commit}&per_page=100"
    path = f"repos/{repository}/actions/workflows/release.yml/runs?{query}"
    wanted = {
        "path": WORKFLOW,
        "event": "workflow_dispatch",
        "status": "completed",
        "conclusion": "success",
        "head_sha": commit,
    }
    runs = [
        run
        for run in json.loads(api(path))["workflow_runs"]
        if all(run[key] == value for key, value in wanted.items())
        and run["head_repository"]["full_name"] == repository
    ]
    if not runs:
        raise ValueError(
            f"no successful preview of {commit}. Run the Release workflow on this commit, "
            "wait for it to pass, then rerun this job"
        )
    return max(runs, key=lambda run: run["id"])


def download(api: Callable[[str], bytes], repository: str, run: dict, name: str) -> io.BytesIO:
    listing = api(f"repos/{repository}/actions/runs/{run['id']}/artifacts?name={name}&per_page=100")
    items = [item for item in json.loads(listing)["artifacts"] if item["name"] == name]
    if not items:
        raise ValueError(f"preview {run['html_url']} has no {name} files")
    item = max(items, key=lambda item: item["id"])
    if item["expired"]:
        raise ValueError(
            f"the {name} files of preview {run['html_url']} expired on {item['expires_at']}. "
            "Run a new preview of this commit, then rerun this job"
        )
    data = api(f"repos/{repository}/actions/artifacts/{item['id']}/zip")
    if f"sha256:{hashlib.sha256(data).hexdigest()}" != item["digest"]:
        raise ValueError(f"{name} doesn't match the digest that preview {run['html_url']} recorded")
    return io.BytesIO(data)


def fetch(
    api: Callable[[str], bytes],
    repository: str,
    commit: str,
    version: str,
    output: Path,
    image: Path,
) -> str:
    run = find_run(api, repository, commit)
    assets = release.expected_assets(version)
    output.mkdir(parents=True)
    with zipfile.ZipFile(download(api, repository, run, BUNDLE)) as archive:
        names = archive.namelist()
        if sorted(names) != sorted(assets | {"SHA256SUMS", "azuniverse.rb"}):
            raise ValueError(f"the preview's files are not a complete {version} release: {sorted(names)}")
        archive.extractall(output)
    checksums = homebrew.parse_checksums(output / "SHA256SUMS")
    actual = {name: hashlib.sha256((output / name).read_bytes()).hexdigest() for name in assets}
    if checksums != actual:
        raise ValueError("the preview's files don't match its SHA256SUMS")
    with zipfile.ZipFile(download(api, repository, run, IMAGE)) as archive:
        image.write_bytes(archive.read(IMAGE_FILE))
    return run["html_url"]


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--image", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        url = fetch(gh, args.repo, args.commit, args.version, args.output, args.image)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        sys.exit(f"preview: {error}")
    print(f"Built and tested by {url}")


if __name__ == "__main__":
    main()
