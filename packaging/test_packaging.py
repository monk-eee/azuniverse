"""Unit tests for Azuniverse release packaging, binstall metadata, and Homebrew formula rendering."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import unittest
import zipfile

if __package__:
    from . import homebrew, preview, release
else:
    import homebrew
    import preview
    import release


BINSTALL_VAR = re.compile(r"\{\s*([a-z0-9-]+)\s*\}")


def expand_binstall_template(template: str, values: dict[str, str]) -> str:
    def replace(match: re.Match[str]) -> str:
        key = match.group(1)
        if key not in values:
            raise KeyError(f"unsupported binstall template variable: {key!r}")
        return values[key]

    return BINSTALL_VAR.sub(replace, template)


def resolve_binstall_for_target(binstall_meta: dict, target: str) -> dict:
    resolved = {
        key: value
        for key, value in binstall_meta.items()
        if key != "overrides"
    }
    overrides = binstall_meta.get("overrides", {})
    if target in overrides:
        resolved.update(overrides[target])
    return resolved


def write_fake_workspace(root: Path, ver: str = "0.2.0") -> None:
    (root / "LICENSE-MIT").write_text("MIT license fixture\n", encoding="utf-8")
    (root / "LICENSE-APACHE").write_text("Apache-2.0 license fixture\n", encoding="utf-8")
    (root / "Cargo.toml").write_text(
        "[workspace]\n"
        'resolver = "3"\n'
        'members = ["crates/azuniverse", "crates/azuniverse-clock"]\n\n'
        "[workspace.package]\n"
        f'version = "{ver}"\n'
        'license = "MIT OR Apache-2.0"\n'
        'repository = "https://github.com/monk-eee/azuniverse"\n',
        encoding="utf-8",
    )
    (root / "crates" / "azuniverse").mkdir(parents=True, exist_ok=True)
    (root / "crates" / "azuniverse" / "Cargo.toml").write_text(
        "[package]\n"
        'name = "azuniverse"\n'
        'description = "Optional local host for the az* emulator family"\n'
        "version.workspace = true\n"
        "license.workspace = true\n\n"
        "[dependencies]\n"
        f'azuniverse-clock = {{ path = "../azuniverse-clock", version = "={ver}" }}\n',
        encoding="utf-8",
    )
    (root / "crates" / "azuniverse-clock").mkdir(parents=True, exist_ok=True)
    (root / "crates" / "azuniverse-clock" / "Cargo.toml").write_text(
        "[package]\n"
        'name = "azuniverse-clock"\n'
        'description = "Clock"\n'
        "version.workspace = true\n"
        "license.workspace = true\n",
        encoding="utf-8",
    )


def write_sbom(path: Path, packages: list[tuple[str, str]]) -> None:
    path.write_text(
        json.dumps(
            {
                "spdxVersion": "SPDX-2.3",
                "SPDXID": "SPDXRef-DOCUMENT",
                "packages": [
                    {
                        "name": name,
                        "versionInfo": ver,
                        "externalRefs": [
                            {
                                "referenceType": "purl",
                                "referenceLocator": f"pkg:cargo/{name}@{ver}",
                            }
                        ],
                    }
                    for name, ver in packages
                ],
            }
        ),
        encoding="utf-8",
    )


def write_full_release_bundle(root: Path, release_version: str) -> Path:
    dist = root / "dist"
    dist.mkdir(parents=True, exist_ok=True)
    binary = root / "azuniverse-fixture"
    binary.write_bytes(b"azuniverse-binary-fixture")
    for target in release.TARGETS:
        release.make_archive(binary, target, release_version, dist)

    (dist / f"azuniverse-{release_version}-src.tar.gz").write_bytes(b"source-archive-fixture")
    shutil.copyfile(release.ROOT / "LICENSE-MIT", dist / "LICENSE-MIT")
    shutil.copyfile(release.ROOT / "LICENSE-APACHE", dist / "LICENSE-APACHE")

    (root / "Cargo.lock").write_text(
        'version = 4\n'
        '[[package]]\nname = "serde"\nversion = "1.0.1"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n',
        encoding="utf-8",
    )
    sbom = dist / f"azuniverse-{release_version}-cargo.spdx.json"
    write_sbom(sbom, [("serde", "1.0.1")])
    release.write_checksums(release_version, dist, root=root)
    return dist


class ReleaseVersionTests(unittest.TestCase):
    def test_workspace_version_and_tag_validation(self):
        current = release.version()
        self.assertRegex(current, release.SEMVER)
        self.assertEqual(release.version(f"v{current}"), current)
        with self.assertRaisesRegex(ValueError, "does not match"):
            release.version("v999.0.0")
        with self.assertRaisesRegex(ValueError, "does not match"):
            release.version(current)

    def test_rejects_invalid_semver_and_mismatched_internal_path_dep_versions(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            write_fake_workspace(root, "0.2.0")
            self.assertEqual(release.version(root=root), "0.2.0")

            # Invalid SemVer in [workspace.package].version fails hard.
            root_manifest = root / "Cargo.toml"
            original_root = root_manifest.read_text(encoding="utf-8")
            root_manifest.write_text(
                original_root.replace('version = "0.2.0"', 'version = "0.2"'),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "unsupported release version"):
                release.version(root=root)
            root_manifest.write_text(original_root, encoding="utf-8")

            # Mismatched internal azuniverse-* path dependency version fails hard.
            host_manifest = root / "crates" / "azuniverse" / "Cargo.toml"
            original_host = host_manifest.read_text(encoding="utf-8")
            for bad_req in ('"0.2.0"', '"=0.1.0"', '"^0.2.0"'):
                host_manifest.write_text(
                    original_host.replace('version = "=0.2.0"', f"version = {bad_req}"),
                    encoding="utf-8",
                )
                with self.subTest(bad_req=bad_req), self.assertRaisesRegex(
                    ValueError, "azuniverse-clock"
                ):
                    release.version(root=root)

            # Missing version on internal path dependency fails hard.
            host_manifest.write_text(
                original_host.replace(', version = "=0.2.0"', ""),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "azuniverse-clock"):
                release.version(root=root)


class ArchiveAndChecksumTests(unittest.TestCase):
    def test_archives_preserve_contents_permissions_and_determinism(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            binary = root / "azuniverse-bin"
            binary.write_bytes(b"deterministic-fixture")

            tar_a = release.make_archive(binary, "aarch64-unknown-linux-gnu", value, root / "a")
            tar_b = release.make_archive(binary, "aarch64-unknown-linux-gnu", value, root / "b")
            self.assertEqual(tar_a.name, f"azuniverse-{value}-aarch64-unknown-linux-gnu.tar.gz")
            self.assertEqual(tar_a.read_bytes(), tar_b.read_bytes())

            with tarfile.open(tar_a) as archive:
                self.assertEqual(
                    set(archive.getnames()),
                    {"azuniverse", "LICENSE-APACHE", "LICENSE-MIT"},
                )
                bin_member = archive.getmember("azuniverse")
                self.assertEqual(bin_member.mode, 0o755)
                self.assertEqual(bin_member.mtime, 0)
                self.assertEqual(archive.extractfile("azuniverse").read(), b"deterministic-fixture")
                self.assertEqual(archive.getmember("LICENSE-MIT").mode, 0o644)
                self.assertEqual(
                    archive.extractfile("LICENSE-MIT").read(),
                    (release.ROOT / "LICENSE-MIT").read_bytes(),
                )
                self.assertEqual(
                    archive.extractfile("LICENSE-APACHE").read(),
                    (release.ROOT / "LICENSE-APACHE").read_bytes(),
                )

            zip_a = release.make_archive(binary, "x86_64-pc-windows-msvc", value, root / "a")
            zip_b = release.make_archive(binary, "x86_64-pc-windows-msvc", value, root / "b")
            self.assertEqual(zip_a.name, f"azuniverse-{value}-x86_64-pc-windows-msvc.zip")
            self.assertEqual(zip_a.read_bytes(), zip_b.read_bytes())

            with zipfile.ZipFile(zip_a) as archive:
                self.assertEqual(
                    set(archive.namelist()),
                    {"azuniverse.exe", "LICENSE-APACHE", "LICENSE-MIT"},
                )
                self.assertEqual(archive.read("azuniverse.exe"), b"deterministic-fixture")
                bin_info = archive.getinfo("azuniverse.exe")
                self.assertEqual((bin_info.external_attr >> 16) & 0o777, 0o755)
                self.assertEqual(bin_info.date_time, (1980, 1, 1, 0, 0, 0))

    def test_archive_rejects_missing_or_directory_binary(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with self.assertRaisesRegex(ValueError, "does not exist"):
                release.make_archive(
                    root / "missing", "x86_64-unknown-linux-gnu", value, root / "out"
                )
            with self.assertRaisesRegex(ValueError, "regular file"):
                release.make_archive(root, "x86_64-unknown-linux-gnu", value, root / "out")

    def test_checksums_rejects_missing_or_unexpected_files(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dist = write_full_release_bundle(root, value)
            (dist / "SHA256SUMS").unlink()

            # Unexpected extra file must fail.
            extra = dist / "unexpected.txt"
            extra.write_text("oops", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unexpected"):
                release.write_checksums(value, dist, root=root)
            self.assertFalse((dist / "SHA256SUMS").exists())
            extra.unlink()

            # Missing required asset must fail.
            removed = dist / f"azuniverse-{value}-src.tar.gz"
            removed.unlink()
            with self.assertRaisesRegex(ValueError, "missing"):
                release.write_checksums(value, dist, root=root)
            self.assertFalse((dist / "SHA256SUMS").exists())

    def test_spdx_inventory_verification_pass_and_failure(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dist = root / "dist"
            dist.mkdir()
            binary = root / "bin"
            binary.write_bytes(b"fixture")
            for target in release.TARGETS:
                release.make_archive(binary, target, value, dist)
            (dist / f"azuniverse-{value}-src.tar.gz").write_bytes(b"src")
            shutil.copyfile(release.ROOT / "LICENSE-MIT", dist / "LICENSE-MIT")
            shutil.copyfile(release.ROOT / "LICENSE-APACHE", dist / "LICENSE-APACHE")

            (root / "Cargo.lock").write_text(
                'version = 4\n'
                '[[package]]\nname = "serde"\nversion = "1.0.1"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                '[[package]]\nname = "tokio"\nversion = "1.45.0"\n'
                'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
                '[[package]]\nname = "azuniverse"\nversion = "0.2.0"\n',
                encoding="utf-8",
            )
            sbom = dist / f"azuniverse-{value}-cargo.spdx.json"
            checksums = dist / "SHA256SUMS"

            # Malformed SPDX header fails.
            sbom.write_text("{}", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "SPDX 2.3"):
                release.write_checksums(value, dist, root=root)
            self.assertFalse(checksums.exists())

            # Missing locked registry package fails.
            write_sbom(sbom, [("serde", "1.0.1")])
            with self.assertRaisesRegex(ValueError, r"missing.*tokio@1\.45\.0"):
                release.write_checksums(value, dist, root=root)
            self.assertFalse(checksums.exists())

            # Complete inventory succeeds and checksums all 10 expected assets.
            write_sbom(sbom, [("serde", "1.0.1"), ("tokio", "1.45.0")])
            release.write_checksums(value, dist, root=root)
            lines = checksums.read_text(encoding="ascii").splitlines()
            self.assertEqual(len(lines), len(release.TARGETS) + 4)
            self.assertIn(
                f"{hashlib.sha256(sbom.read_bytes()).hexdigest()}  {sbom.name}",
                lines,
            )


class BinstallMetadataTests(unittest.TestCase):
    def test_binstall_templates_match_release_archives_for_every_target(self):
        with (release.ROOT / "Cargo.toml").open("rb") as root_file:
            workspace_pkg = tomllib.load(root_file)["workspace"]["package"]
        with (release.ROOT / "crates" / "azuniverse" / "Cargo.toml").open("rb") as host_file:
            package = tomllib.load(host_file)["package"]

        binstall = package["metadata"]["binstall"]
        release_version = release.version()
        repo = workspace_pkg["repository"].rstrip("/")
        name = package["name"]

        overrides = binstall.get("overrides", {})
        self.assertTrue(
            set(overrides).issubset(set(release.TARGETS)),
            f"unexpected binstall override target(s): {sorted(set(overrides) - set(release.TARGETS))}",
        )

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            binary = root / "azuniverse-bin"
            binary.write_bytes(b"binstall-fixture")

            for target in release.TARGETS:
                with self.subTest(target=target):
                    windows = target.endswith("-windows-msvc")
                    effective = resolve_binstall_for_target(binstall, target)
                    expected_fmt = "zip" if windows else "tgz"
                    self.assertEqual(effective["pkg-fmt"], expected_fmt)

                    variables = {
                        "repo": repo,
                        "version": release_version,
                        "name": name,
                        "bin": name,
                        "target": target,
                        "binary-ext": ".exe" if windows else "",
                    }
                    pkg_url = expand_binstall_template(effective["pkg-url"], variables)
                    bin_dir = expand_binstall_template(effective["bin-dir"], variables)

                    expected_asset = release.archive_name(release_version, target)
                    expected_url = (
                        f"{repo}/releases/download/v{release_version}/{expected_asset}"
                    )
                    self.assertEqual(pkg_url, expected_url)

                    archive_path = release.make_archive(
                        binary, target, release_version, root / "out"
                    )
                    self.assertEqual(archive_path.name, expected_asset)
                    if windows:
                        with zipfile.ZipFile(archive_path) as archive:
                            self.assertIn(bin_dir, archive.namelist())
                            self.assertEqual(bin_dir, "azuniverse.exe")
                    else:
                        with tarfile.open(archive_path) as archive:
                            self.assertIn(bin_dir, archive.getnames())
                            self.assertEqual(bin_dir, "azuniverse")


class HomebrewFormulaTests(unittest.TestCase):
    def test_generates_deterministic_formula_from_release_bundle(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dist = write_full_release_bundle(root, value)
            checksums = homebrew.parse_checksums(dist / "SHA256SUMS")

            first = homebrew.render_formula(f"v{value}", checksums, "monk-eee/azuniverse")
            second = homebrew.render_formula(value, checksums, "monk-eee/azuniverse")
            self.assertEqual(first, second)

            self.assertIn("class Azuniverse < Formula\n", first)
            self.assertIn('homepage "https://github.com/monk-eee/azuniverse"\n', first)
            self.assertNotIn('version "', first)
            self.assertIn('license any_of: ["MIT", "Apache-2.0"]\n', first)
            self.assertIn('bin.install "azuniverse"\n', first)
            self.assertIn(
                'assert_match "azuniverse #{version}", shell_output("#{bin}/azuniverse --version")\n',
                first,
            )

            for _, _, target in homebrew.HOMEBREW_TARGETS:
                asset = release.archive_name(value, target)
                digest = hashlib.sha256((dist / asset).read_bytes()).hexdigest()
                expected_url = (
                    f"https://github.com/monk-eee/azuniverse/releases/download/v{value}/{asset}"
                )
                self.assertIn(f'url "{expected_url}"', first)
                self.assertIn(f'sha256 "{digest}"', first)

            self.assertNotIn("windows-msvc", first)
            self.assertNotIn(".zip", first)

            openers = len(re.findall(r"^\s*(?:class\b|def\b|.*\bdo$)", first, re.M))
            closers = len(re.findall(r"^\s*end$", first, re.M))
            self.assertEqual(openers, closers)

            ruby = shutil.which("ruby")
            if ruby is not None:
                formula_path = root / "azuniverse.rb"
                formula_path.write_text(first, encoding="utf-8", newline="\n")
                checked = subprocess.run(
                    [ruby, "-c", str(formula_path)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(checked.returncode, 0, checked.stderr)

    def test_cli_writes_output_file_and_prints_identically(self):
        value = release.version()
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            dist = write_full_release_bundle(root, value)
            checksums_path = dist / "SHA256SUMS"
            output_path = root / "out" / "azuniverse.rb"

            homebrew.main(
                [
                    "--checksums",
                    str(checksums_path),
                    "--repo",
                    "monk-eee/azuniverse",
                    "--output",
                    str(output_path),
                ]
            )
            written = output_path.read_text(encoding="utf-8")
            self.assertNotIn("\r\n", output_path.read_bytes().decode("utf-8"))

            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                homebrew.main(
                    [
                        "--version",
                        f"v{value}",
                        "--checksums",
                        str(checksums_path),
                        "--repo",
                        "monk-eee/azuniverse",
                    ]
                )
            self.assertEqual(stdout.getvalue(), written)

            script = release.ROOT / "packaging" / "homebrew.py"
            direct = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--version",
                    f"v{value}",
                    "--checksums",
                    str(checksums_path),
                    "--repo",
                    "monk-eee/azuniverse",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(direct.returncode, 0, direct.stderr)
            self.assertEqual(direct.stdout, written)

    def test_error_paths_fail_hard(self):
        value = release.version()
        valid_hex = "a" * 64
        complete = {
            release.archive_name(value, target): valid_hex
            for _, _, target in homebrew.HOMEBREW_TARGETS
        }

        for _, _, target in homebrew.HOMEBREW_TARGETS:
            partial = dict(complete)
            asset = release.archive_name(value, target)
            del partial[asset]
            with self.subTest(missing=asset), self.assertRaisesRegex(
                ValueError, re.escape(asset)
            ):
                homebrew.render_formula(value, partial)

        for bad_digest in ("", "abc123", "A" * 64, "g" * 64, "a" * 63, "a" * 65):
            broken = dict(complete)
            broken[release.archive_name(value, "aarch64-apple-darwin")] = bad_digest
            with self.subTest(bad_digest=bad_digest), self.assertRaisesRegex(
                ValueError, "invalid SHA-256"
            ):
                homebrew.render_formula(value, broken)

        for bad_version in ("", "vv0.2.0", "0.2", "latest", "0.2.0; rm -rf /"):
            with self.subTest(bad_version=bad_version), self.assertRaisesRegex(
                ValueError, "unsupported release version"
            ):
                homebrew.parse_version(bad_version)

        for bad_repo in (
            "",
            "azuniverse",
            "https://github.com/monk-eee/azuniverse",
            "monk-eee/azuniverse/extra",
            "monk-eee/..azuniverse",
            "-monk/azuniverse",
            "monk-eee/azuniverse-",
            'monk-eee/azuniverse"#{exit}',
        ):
            with self.subTest(bad_repo=bad_repo), self.assertRaisesRegex(
                ValueError, "invalid GitHub repository"
            ):
                homebrew.validate_repo(bad_repo)

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for label, content, pattern in (
                ("empty", "\n\n", "empty"),
                ("bad-hex", f"{'Z' * 64}  azuniverse-{value}-aarch64-apple-darwin.tar.gz\n", "malformed"),
                ("single-space", f"{valid_hex} azuniverse-{value}-aarch64-apple-darwin.tar.gz\n", "malformed"),
                (
                    "duplicate",
                    f"{valid_hex}  azuniverse-{value}-aarch64-apple-darwin.tar.gz\n"
                    f"{'b' * 64}  azuniverse-{value}-aarch64-apple-darwin.tar.gz\n",
                    "duplicate",
                ),
            ):
                path = root / f"{label}.sums"
                path.write_text(content, encoding="utf-8")
                with self.subTest(label=label), self.assertRaisesRegex(ValueError, pattern):
                    homebrew.parse_checksums(path)

            sums = root / "partial.sums"
            sums.write_text(
                f"{valid_hex}  azuniverse-0.2.0-aarch64-apple-darwin.tar.gz\n",
                encoding="utf-8",
            )
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit) as exited:
                homebrew.main(["--version", "v0.2.0", "--checksums", str(sums)])
            self.assertEqual(exited.exception.code, 1)
            self.assertIn("missing required Homebrew checksums", stderr.getvalue())


class PreviewTests(unittest.TestCase):
    REPO = "monk-eee/azuniverse"
    COMMIT = "a" * 40

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.output = Path(directory.name) / "dist"
        self.files = {name: name.encode() for name in release.expected_assets("1.2.3")}
        self.files["SHA256SUMS"] = "".join(
            f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in self.files.items()
        ).encode()
        self.files["azuniverse.rb"] = b"formula"
        self.run = {
            "id": 7,
            "html_url": "https://example.invalid/runs/7",
            "path": preview.WORKFLOW,
            "event": "workflow_dispatch",
            "status": "completed",
            "conclusion": "success",
            "head_sha": self.COMMIT,
            "head_repository": {"full_name": self.REPO},
        }
        self.image = self.output.with_name("image.tar")
        # What each artifact's listing says beyond its real digest.
        self.changes = {preview.BUNDLE: {}, preview.IMAGE: {}}

    def fetch(self, version="1.2.3"):
        packed = {}
        for name, files in {
            preview.BUNDLE: self.files,
            preview.IMAGE: {preview.IMAGE_FILE: b"image"},
        }.items():
            data = io.BytesIO()
            with zipfile.ZipFile(data, "w") as archive:
                for file, content in files.items():
                    archive.writestr(file, content)
            packed[name] = data.getvalue()

        def api(path):
            for number, (name, data) in enumerate(packed.items()):
                if path.endswith(f"/artifacts/{number}/zip"):
                    return data
                if f"/runs/7/artifacts?name={name}&" in path:
                    digest = "sha256:" + hashlib.sha256(data).hexdigest()
                    item = {"id": number, "name": name, "digest": digest, "expired": False}
                    return json.dumps({"artifacts": [{**item, **self.changes[name]}]}).encode()
            self.assertIn(f"head_sha={self.COMMIT}", path)
            return json.dumps({"workflow_runs": [self.run]}).encode()

        return preview.fetch(api, self.REPO, self.COMMIT, version, self.output, self.image)

    def test_returns_the_tested_files_unchanged(self):
        self.assertEqual(self.fetch(), self.run["html_url"])
        self.assertEqual({p.name: p.read_bytes() for p in self.output.iterdir()}, self.files)
        self.assertEqual(self.image.read_bytes(), b"image")

    def test_refuses_every_other_run(self):
        for key, value in {
            "path": ".github/workflows/ci.yml",
            "event": "pull_request",
            "status": "in_progress",
            "conclusion": "failure",
            "head_sha": "b" * 40,
            "head_repository": {"full_name": "someone/azuniverse"},
        }.items():
            with self.subTest(key), self.assertRaisesRegex(ValueError, "no successful preview"):
                good, self.run = self.run, {**self.run, key: value}
                try:
                    self.fetch()
                finally:
                    self.run = good

    def test_refuses_expired_altered_or_mismatched_files(self):
        def refuse(message, version="1.2.3"):
            self.output = self.output.with_name(self.output.name + "x")
            with self.assertRaisesRegex(ValueError, message):
                self.fetch(version)
            self.assertFalse(self.image.exists())

        for name in self.changes:
            with self.subTest(name):
                self.changes[name] = {"expired": True, "expires_at": "2027-01-01"}
                refuse(f"{name} files of preview .* expired on 2027-01-01. Run a new preview")
                self.changes[name] = {"digest": "sha256:" + "0" * 64}
                refuse(f"{name} doesn't match the digest")
                self.changes[name] = {}
        refuse("not a complete 1.2.4 release", "1.2.4")
        self.files["LICENSE-MIT"] = b"altered"
        refuse("SHA256SUMS")


class ReleaseWorkflowAlignmentTests(unittest.TestCase):
    def test_release_workflow_targets_audits_and_formula_ordering(self):
        workflow = (release.ROOT / ".github" / "workflows" / "release.yml").read_text(
            encoding="utf-8"
        )
        targets = tuple(re.findall(r"^\s*target:\s*(\S+)\s*$", workflow, re.M))
        self.assertEqual(targets, release.TARGETS)
        self.assertIn('python -m unittest discover -s packaging -p "test_*.py"', workflow)

        checksums_pos = workflow.find("python3 packaging/release.py checksums --directory dist")
        homebrew_pos = workflow.find("python3 packaging/homebrew.py")
        self.assertGreater(checksums_pos, -1)
        self.assertGreater(homebrew_pos, checksums_pos)
        self.assertIn("--checksums dist/SHA256SUMS", workflow)
        self.assertIn("--output dist/azuniverse.rb", workflow)


if __name__ == "__main__":
    unittest.main()
