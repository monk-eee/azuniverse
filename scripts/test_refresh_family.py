# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Offline behavior of the family-table refresh: no network access."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import tomllib
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parent


def load():
    spec = importlib.util.spec_from_file_location("refresh_family", SCRIPTS / "refresh-family.py")
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load refresh-family.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


REFRESH = load()


class ClassifyTests(unittest.TestCase):
    def test_resolves_workspace_requirements_and_renamed_packages(self) -> None:
        root = {
            "workspace": {"dependencies": {
                "azuniverse-clock": "=0.3.7",
                "clock2": {"package": "azuniverse-tls", "version": "=0.3.6"},
            }},
            "dependencies": {"azuniverse-clock": {"workspace": True}, "serde": "1"},
        }
        member = {"dependencies": {"clock2": {"workspace": True}}}
        self.assertEqual(REFRESH.classify([root, member]), ({"clock": "=0.3.7", "tls": "=0.3.6"}, {}))

    def test_keeps_dev_only_pins_apart_and_reads_target_tables(self) -> None:
        manifest = {
            "dependencies": {"azuniverse-runtime": "=0.3.7"},
            "dev-dependencies": {"azuniverse-runtime": "=0.3.7", "azuniverse-testkit": "=0.3.1"},
            "target": {"cfg(windows)": {"dependencies": {"azuniverse-store": "=0.3.1"}}},
        }
        self.assertEqual(
            REFRESH.classify([manifest]),
            ({"runtime": "=0.3.7", "store": "=0.3.1"}, {"testkit": "=0.3.1"}),
        )

    def test_rejects_conflicting_requirements(self) -> None:
        manifests = [{"dependencies": {"azuniverse-clock": "=0.3.7"}}, {"dependencies": {"azuniverse-clock": "=0.3.6"}}]
        with self.assertRaises(REFRESH.RefreshError):
            REFRESH.classify(manifests)

    def test_rejects_different_normal_and_dev_pins_for_the_same_package(self) -> None:
        manifest = {
            "dependencies": {"azuniverse-clock": "=0.3.7"},
            "dev-dependencies": {"azuniverse-clock": "=0.3.6"},
        }
        with self.assertRaisesRegex(REFRESH.RefreshError, "differs from dev"):
            REFRESH.classify([manifest])


class AssetTests(unittest.TestCase):
    def test_counts_only_native_archives_for_the_version(self) -> None:
        assets = [
            "azbus-0.2.0-x86_64-unknown-linux-gnu.tar.gz",
            "azbus-0.2.0-x86_64-pc-windows-msvc.zip",
            "azbus-0.2.0-src.tar.gz",
            "azbus-0.1.0-x86_64-unknown-linux-gnu.tar.gz",
            "SHA256SUMS",
        ]
        self.assertEqual(REFRESH.native_archives("azbus", "0.2.0", assets), 2)


class HomebrewTests(unittest.TestCase):
    def test_reads_the_version_from_download_urls(self) -> None:
        formula = (
            'url "https://github.com/monk-eee/azbus/releases/download/v0.2.1/azbus-0.2.1-aarch64-apple-darwin.tar.gz"\n'
            'url "https://github.com/monk-eee/azbus/releases/download/v0.2.1/azbus-0.2.1-x86_64-apple-darwin.tar.gz"\n'
        )
        self.assertEqual(REFRESH.formula_version(formula), "0.2.1")

    def test_an_explicit_version_wins(self) -> None:
        formula = '  version "0.3.9"\n  url "https://example.test/releases/download/v0.3.8/a.tar.gz"\n'
        self.assertEqual(REFRESH.formula_version(formula), "0.3.9")

    def test_mixed_download_versions_are_not_a_release(self) -> None:
        formula = (
            'url "https://github.com/monk-eee/azbus/releases/download/v0.2.1/a.tar.gz"\n'
            'url "https://github.com/monk-eee/azbus/releases/download/v0.2.0/b.tar.gz"\n'
        )
        self.assertIsNone(REFRESH.formula_version(formula))


class RenderTests(unittest.TestCase):
    def test_family_file_reads_back_unchanged(self) -> None:
        data = tomllib.loads(REFRESH.FAMILY.read_text(encoding="utf-8"))
        self.assertEqual(tomllib.loads(REFRESH.render(data)), data)

    def test_planned_products_are_kept_as_written(self) -> None:
        planned = {"name": "eventgrid", "planned": True, "ports": "10080"}
        self.assertIs(REFRESH.refresh_product(planned), planned)

    def test_unreleased_products_read_main_pins_from_their_manifest(self) -> None:
        product = {"name": "azredit", "manifest": "checker/Cargo.toml", "unreleased": True, "ports": "6380"}
        files = {
            "checker/Cargo.toml": '[workspace]\nmembers = ["cli"]\n[dependencies]\nazuniverse-identity = "=0.4.1"',
            "checker/cli/Cargo.toml": '[dev-dependencies]\nazuniverse-clock = "=0.4.1"',
        }
        with (
            patch.object(REFRESH, "raw", side_effect=lambda repo, ref, path: files[path]),
            patch.object(REFRESH, "latest_release", side_effect=REFRESH.RefreshError("none", status=404)),
        ):
            result = REFRESH.refresh_product(product)
        self.assertEqual(
            result,
            product | {"main_pins": {"identity": "=0.4.1"}, "main_dev_pins": {"clock": "=0.4.1"}},
        )

    def test_an_unreleased_product_that_has_released_fails(self) -> None:
        product = {"name": "azredit", "unreleased": True}
        with (
            patch.object(REFRESH, "manifests", return_value=[{}]),
            patch.object(REFRESH, "latest_release", return_value=("v0.1.0", [])),
        ):
            with self.assertRaisesRegex(REFRESH.RefreshError, "remove `unreleased`"):
                REFRESH.refresh_product(product)

    def test_platform_package_count_and_names_are_from_the_tag_not_main(self) -> None:
        platform = {"repo": "azuniverse", "service": "host", "surface": "UI", "ports": "10010"}
        main = '[workspace.package]\nversion = "0.4.0"\n[workspace]\nmembers = ["new-crate"]'
        with (
            patch.object(REFRESH, "latest_release", return_value=("v0.3.9", [])),
            patch.object(REFRESH, "raw", return_value=main),
            patch.object(REFRESH, "manifests", return_value=[{}, {"package": {"name": "old-crate"}}]),
            patch.object(REFRESH, "on_crates_io", side_effect=lambda name, version: (name, version) == ("old-crate", "0.3.9")),
            patch.object(REFRESH, "on_homebrew", return_value=False),
            patch.object(REFRESH, "on_ghcr", return_value=False),
        ):
            result = REFRESH.refresh_platform(platform)
        self.assertEqual(
            (result["release"], result["main"], result["packages"], result["crates_io"]),
            ("0.3.9", "0.4.0", 1, 1),
        )


if __name__ == "__main__":
    unittest.main()
