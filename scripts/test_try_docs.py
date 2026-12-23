"""Check offline that the nightly docs test still understands the docs."""

import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("try_docs", Path(__file__).with_name("try-docs.py"))
try_docs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(try_docs)
README = try_docs.read("README.md")


class DocsLayoutTests(unittest.TestCase):
    def test_reads_versions_commands_and_links_from_the_current_docs(self):
        versions = try_docs.documented_versions(README)
        self.assertEqual(sorted(versions), ["azbus", "azcipher", "azcrate", "azforge", "azguard", "azuifer"])
        self.assertEqual([command.split()[1] for command in try_docs.workbench_commands(README)], ["azcipher", "azcrate"])
        self.assertIn(("azbus", f"v{versions['azbus']}", "Cargo.toml"), try_docs.tag_links(README))

    def test_reads_the_whole_ci_example(self):
        services, wait = try_docs.ci_example(README)
        self.assertEqual([service["name"] for service in services], ["azuifer", "azbus", "azguard"])
        for service in services:
            version = try_docs.documented_versions(README)[service["name"]]
            self.assertEqual(service["image"], f"ghcr.io/monk-eee/{service['name']}:{version}")
            self.assertTrue(service["ports"])
        self.assertEqual(services[0]["env"]["AZUIFER_IN_MEMORY"], "true")
        self.assertIn("/readyz", wait)


if __name__ == "__main__":
    unittest.main()
