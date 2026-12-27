"""python -I bench/release/tool_test.py"""

import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import tool  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
SHOW = """Counters:
  _RNvCs1_11v2_postgres4open:
    Hash: 0x0123
    Counters: 2
    Block counts: [0, 7]
  _RNvCs2_9v2_sqlite4open:
    Hash: 0x0124
    Counters: 1
    Block counts: [0]
  lib.rs:_RNvCs3_7__engine4main:
    Hash: 0x0125
    Counters: 1
    Function count: 3
Instrumentation level: IR
"""


class ToolTest(unittest.TestCase):
    def test_only_functions_with_counts(self):
        names = tool.counted(SHOW)
        self.assertEqual(len(names), 2)
        self.assertTrue(tool.has_crate(names, "v2_postgres"))
        self.assertTrue(tool.has_crate(names, "_engine"))
        self.assertFalse(tool.has_crate(names, "v2_sqlite"))

    def test_legacy_names(self):
        self.assertTrue(tool.has_crate(["_ZN11v2_postgres4open17hab"], "v2_postgres"))
        self.assertFalse(tool.has_crate(["_ZN111v2_postgres"], "v2_postgres"))

    def test_the_app_loads_what_it_needs(self):
        loaded = tool.app_modules(REPO)
        for name in ("db", "postgres", "sqlite", "login", "compression"):
            self.assertIn(name, loaded)
        self.assertLess(loaded.index("db"), loaded.index("postgres"))

    def test_every_module_can_be_named(self):
        known = tool.catalog(REPO)
        self.assertIn("csv", known)
        self.assertNotIn("sse", known)
        with self.assertRaises(SystemExit):
            tool.closure(known, ["nothing"])

    def test_trained_report(self):
        names = tool.counted(SHOW)
        lines, good = tool.trained(REPO, names, ["postgres"], ["db", "postgres", "csv"])
        self.assertTrue(good)
        self.assertIn("db: no library", lines)
        self.assertIn("csv: not trained (built without profile data)", lines)
        _, good = tool.trained(REPO, names, ["sqlite"], ["sqlite"])
        self.assertFalse(good)
        _, good = tool.trained(REPO, [], [], [])
        self.assertFalse(good)

    def test_scan_looks_into_the_compressed_members(self):
        with tempfile.TemporaryDirectory() as folder:
            clean, dirty = Path(folder, "a.whl"), Path(folder, "b.whl")
            for path, data in ((clean, b"cargo/registry/x.rs"), (dirty, b"\0/root/vector2/x.rs\0")):
                with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
                    archive.writestr("vector2/module.so", data * 100)
            faults = tool.scan([clean, dirty])
            self.assertEqual(len(faults), 1)
            self.assertIn("b.whl: vector2/module.so: /root/", faults[0])
            text = tool.about(Path(folder), ["commit=abc", "rustc=1.101.0 (x=y)"])
            self.assertIn("commit: abc", text)
            self.assertIn("rustc: 1.101.0 (x=y)", text)
            self.assertEqual(text.count(".whl"), 2)


if __name__ == "__main__":
    unittest.main()
