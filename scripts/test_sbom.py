"""Offline regression tests for inventory consistency."""
import unittest
from sbom import rust_graph, verify_graph
from weekly_inventory import locked, summarize


class InventoryTests(unittest.TestCase):
    def test_weekly_report_distinguishes_baseline_updates_and_unchanged(self):
        packages = locked(
            '[[package]]\nname="app"\nversion="1"\n[[package]]\nname="a"\nversion="2"\nsource="registry"',
            "lockfileVersion: '9.0'\npackages:\n  '@group/pkg@1':\nsnapshots:\n",
        )
        self.assertEqual(packages, {"cargo/a@2", "npm/@group/pkg@1"})
        self.assertIn("baseline", summarize(packages, None)[0])
        self.assertIn("### Added (0)", summarize(packages, packages))
        changes = summarize(packages, {"cargo/a@1", "npm/@group/pkg@1"})
        self.assertIn("    cargo/a@2", changes)
        self.assertIn("    cargo/a@1", changes)
        self.assertNotIn("    npm/@group/pkg@1", changes)

    def test_graph_requires_declared_dependencies(self):
        bom = {"metadata": {"component": {"bom-ref": "app"}}, "components": [],
               "dependencies": [{"ref": "app", "dependsOn": ["missing"]}]}
        with self.assertRaisesRegex(ValueError, "Unresolved"):
            verify_graph(bom)
        bom["components"].append({"bom-ref": "missing"})
        with self.assertRaisesRegex(ValueError, "disagree"):
            verify_graph(bom)
        bom["dependencies"].append({"ref": "missing"})
        verify_graph(bom)
        bom["dependencies"][0]["dependsOn"] = []
        with self.assertRaisesRegex(ValueError, "Unreachable"):
            verify_graph(bom)
        bom["components"].append({"bom-ref": "app"})
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            verify_graph(bom)

    def test_same_crate_different_versions(self):
        packages = [
            {"name": "velocal-trainer-app", "version": "1", "dependencies": ["dep 2"]},
            {"name": "velocal-trainer", "version": "1"},
            {"name": "dep", "version": "1"}, {"name": "dep", "version": "2"},
        ]
        _, edges, _ = rust_graph(packages)
        self.assertEqual(edges[0]["dependsOn"], ["workspace:dep@2"])
        packages[0]["dependencies"] = ["dep"]
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            rust_graph(packages)


if __name__ == "__main__":
    unittest.main()
