# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Behavior regressions for the portable repository audits."""

from __future__ import annotations

import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent


def load(name: str):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / f"{name}.py")
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load audit script {name}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


DOCS = load("audit-docs")
SIZES = load("audit-file-size")


class FixtureTests(unittest.TestCase):
    def setUp(self) -> None:
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)

    def write(self, relative: str, text: str) -> None:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run_script(self, name: str, *args: str) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        env.pop("AUDIT_BASE", None)
        return subprocess.run(
            [sys.executable, str(SCRIPTS / name), "--root", str(self.root), *args],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )


class DocsTests(FixtureTests):
    def setUp(self) -> None:
        super().setUp()
        self.write("README.md", "# Intro\n\n[Decision](docs/adr.d/0001-first.md#context)\n")
        self.write(
            "docs/adr.d/README.md",
            "# ADRs\n\n| Record | Status |\n| --- | --- |\n"
            "| [First](0001-first.md) | Proposed |\n",
        )
        self.write(
            "docs/adr.d/0001-first.md",
            "# ADR-0001\n\n- **Status:** Proposed\n\n## Context\n",
        )

    def assert_error(self, fragment: str) -> None:
        errors = DOCS.audit(self.root)
        self.assertTrue(any(fragment in error for error in errors), errors)

    def test_valid_docs_and_cli(self) -> None:
        self.assertEqual(DOCS.audit(self.root), [])
        result = self.run_script("audit-docs.py")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("docs ok", result.stdout)

    def test_missing_target_and_wrong_case_fail(self) -> None:
        for target in ("missing.md", "readme.md"):
            with self.subTest(target=target):
                self.write("BROKEN.md", f"[bad]({target})\n")
                self.assert_error(f"broken link {target}")
        result = self.run_script("audit-docs.py")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("broken link", result.stderr)

    def test_anchors_and_duplicate_headings(self) -> None:
        self.write(
            "README.md",
            "# One\n\n## Same\n\n## Same\n\n"
            "[first](#same)\n[second](#same-1)\n[bad](#same-2)\n",
        )
        errors = DOCS.audit(self.root)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("missing anchor #same-2", errors[0])

    def test_fenced_and_inline_code_are_not_links(self) -> None:
        self.write(
            "README.md",
            "# Intro\n`[inline](missing.md)`\n\n"
            "````text\n[fenced](missing.md)\n`````\n"
            "[real](docs/adr.d/README.md)\n",
        )
        self.assertEqual(DOCS.audit(self.root), [])

    def test_encoded_paths_reference_links_and_external_urls(self) -> None:
        self.write("docs/a file.md", "# A heading\n")
        self.write(
            "README.md",
            "[space](docs/a%20file.md#a-heading)\n"
            "[reference][guide]\n[guide]: <docs/a%20file.md#a-heading>\n"
            "[external](https://example.invalid/not-checked)\n",
        )
        self.assertEqual(DOCS.audit(self.root), [])

    def test_links_outside_repository_fail(self) -> None:
        self.write("README.md", "[outside](../outside.md)\n")
        self.assert_error("broken link ../outside.md")

    def test_missing_index_and_unindexed_record_fail(self) -> None:
        (self.root / "docs" / "adr.d" / "README.md").unlink()
        self.assert_error("missing ADR index")
        self.write("docs/adr.d/README.md", "# ADRs\n")
        self.assert_error("not indexed")

    def test_adr_number_collision_and_gap_fail(self) -> None:
        self.write("docs/adr.d/0001-duplicate.md", "# Duplicate\n")
        self.write("docs/adr.d/0003-gap.md", "# Gap\n")
        self.assert_error("duplicate ADR number 0001")
        self.assert_error("ADR number 0002 is missing")

    def test_missing_invalid_and_mismatched_statuses_fail(self) -> None:
        for status, fragment in (
            ("", "expected exactly one"),
            ("- **Status:** Done\n", "unknown status"),
            ("- **Status:** Accepted\n", "index status does not match"),
        ):
            with self.subTest(status=status):
                self.write("docs/adr.d/0001-first.md", f"# ADR\n{status}\n## Context\n")
                self.assert_error(fragment)

    def test_superseding_self_or_missing_record_fails(self) -> None:
        for number in ("0001", "0999"):
            with self.subTest(number=number):
                self.write(
                    "docs/adr.d/0001-first.md",
                    f"# ADR\n- **Status:** Superseded by ADR-{number}\n## Context\n",
                )
                self.assert_error(f"invalid superseding ADR-{number}")

    def test_valid_superseded_status_passes(self) -> None:
        self.write(
            "docs/adr.d/0001-first.md",
            "# ADR\n- **Status:** Superseded by ADR-0002\n## Context\n",
        )
        self.write("docs/adr.d/0002-second.md", "# ADR\n- **Status:** Accepted\n")
        self.write(
            "docs/adr.d/README.md",
            "| [First](0001-first.md) | Superseded by ADR-0002 |\n"
            "| [Second](0002-second.md) | Accepted |\n",
        )
        self.assertEqual(DOCS.audit(self.root), [])


class SizeTests(FixtureTests):
    def test_exact_watch_and_hard_thresholds(self) -> None:
        for count in (999, 1000, 1999, 2000):
            with self.subTest(lines=count):
                self.write("src/example.rs", "// line\n" * count)
                notes, errors = SIZES.audit(self.root)
                self.assertEqual(bool(errors), count >= 2000, errors)
                self.assertEqual(
                    any(note.startswith("watch:") for note in notes),
                    1000 <= count < 2000,
                    notes,
                )

    def test_environment_build_outputs_and_non_source_are_excluded(self) -> None:
        for relative in (
            ".venv/lib/package.py", "target/generated.rs",
            "node_modules/package/index.js", "docs/spec.md",
        ):
            self.write(relative, "line\n" * 2500)
        _, errors = SIZES.audit(self.root)
        self.assertEqual(errors, [])

    def test_final_line_without_newline_counts(self) -> None:
        self.write("source.py", "pass\n" * 1999 + "pass")
        result = self.run_script("audit-file-size.py")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("2000 lines", result.stderr)

    def test_snapshot_cli_explains_missing_growth_comparison(self) -> None:
        result = self.run_script("audit-file-size.py")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("growth not evaluated", result.stdout)

    def test_invalid_base_and_missing_root_fail_explicitly(self) -> None:
        result = self.run_script("audit-file-size.py", "--base", "missing-ref")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Git baseline command failed", result.stderr)
        with self.assertRaisesRegex(ValueError, "root is not a directory"):
            SIZES.audit(self.root / "missing")

    def test_growth_against_real_git_base(self) -> None:
        self.write("src/large.rs", "// line\n" * 1000)
        for args in (
            ("init", "--quiet"),
            ("add", "."),
            ("-c", "user.name=Audit Test", "-c", "user.email=audit@example.invalid",
             "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "baseline"),
        ):
            SIZES.git(self.root, *args)
        self.write("src/large.rs", "// line\n" * 1001)
        notes, errors = SIZES.audit(self.root, "HEAD")
        self.assertEqual(errors, [])
        self.assertTrue(any("1000 -> 1001 (+1 lines" in note for note in notes), notes)
        self.write("src/large.rs", "// line\n" * 1000)
        notes, _ = SIZES.audit(self.root, "HEAD")
        self.assertFalse(any(note.startswith("growth:") for note in notes), notes)


if __name__ == "__main__":
    unittest.main()
