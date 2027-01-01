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
        self.assertIn("csv: no counts (built without profile data)", lines)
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


class VersionTest(unittest.TestCase):
    def repository(self, folder: str) -> Path:
        src = Path(folder)
        files = {
            "pyproject.toml": '[project]\nname = "vector2api"\nversion = "2.0.0b2"\n',
            "Cargo.toml": '[workspace.package]\nversion = "2.0.0-beta.2"\n[dependencies]\nx = { version = "2.0.0" }\n',
            "Cargo.lock": '[[package]]\nname = "v2-core"\nversion = "2.0.0-beta.2"\n[[package]]\nname = "v2-x"\nversion = "1.0.0"\nsource = "registry"\n',
            "CHANGELOG.md": "# Changes\n\n## 2.0.0b2\n\nOne [thing](docs/a.md#b), [two](https://x.example).\n\n### New\n\n- Two.\n\n## 2.0.0b1\n\nOld.\n",
        }
        files |= dict.fromkeys(tool.TOLD, 'Install "vector2api==2.0.0b2". The stable version is 1.0.0. Python 3.15.3\n')
        for name, text in files.items():
            (src / name).parent.mkdir(parents=True, exist_ok=True)
            (src / name).write_text(text, encoding="utf-8")
        return src

    def test_a_version_is_written_everywhere_and_a_forgotten_place_is_told(self):
        with tempfile.TemporaryDirectory() as folder:
            src = self.repository(folder)
            self.assertEqual(tool.version_faults(src), [])
            self.assertEqual(tool.notes(src), f"One [thing]({tool.HOME}/blob/v2.0.0b2/docs/a.md#b), [two](https://x.example).\n\n### New\n\n- Two.\n")
            changed = tool.bump(src, "2.0.0rc1")
            self.assertEqual(len(changed), 2 + len(tool.TOLD))
            self.assertIn('version = "2.0.0-rc.1"\n[dependencies]\nx = { version = "2.0.0" }', (src / "Cargo.toml").read_text())
            self.assertIn("The stable version is 1.0.0. Python 3.15.3", (src / "README.md").read_text())
            faults = tool.version_faults(src)
            self.assertEqual([fault.split(":")[0] for fault in faults], ["Cargo.lock", "tool"], faults)
            (src / "README.md").write_text("vector2api==2.0.0b2, now 2.0.0rc1")
            self.assertTrue(any(fault.startswith("README.md") for fault in tool.version_faults(src)))

    def test_only_a_version_is_taken(self):
        self.assertEqual([tool.cargo_version(one) for one in ("2.1.0", "2.1.0a3", "2.1.0b12")], ["2.1.0", "2.1.0-alpha.3", "2.1.0-beta.12"])
        for wrong in ("2.1", "2.1.0-beta.1", "v2.1.0", "2.1.0b", "2.1.0 "):
            with self.assertRaises(SystemExit):
                tool.cargo_version(wrong)

    def test_the_places_of_this_repository_are_there(self):
        for name in tool.TOLD:
            self.assertIn(tool.current(REPO), (REPO / name).read_text(encoding="utf-8"), name)


class ScanTest(unittest.TestCase):
    def found(self, data):
        with tempfile.TemporaryDirectory() as folder:
            wheel = Path(folder, "a.whl")
            with zipfile.ZipFile(wheel, "w", zipfile.ZIP_DEFLATED) as archive:
                archive.writestr("vector2/module.pyd", data)
            return tool.scan([wheel])

    def test_the_folders_of_windows_and_macos_computers(self):
        for data in (
            rb"\0C:\Users\runneradmin\.cargo\registry\x.c\0",
            rb"C:/Users/someone/x.c",
            rb"d:\Users\someone\x.c",
            rb"D:\a\repo\repo\x.c",
            rb"D:/a/repo/x.c",
            b"\0/Users/runner/work/x.c",
        ):
            self.assertEqual(len(self.found(data)), 1, data)

    def test_words_that_are_no_path_of_a_computer(self):
        for data in (
            rb"cargo\registry\x.c",
            rb"C:\v2\target\release",
            rb"C:\abc\x",
            b"https://example.org/Users/ann/",
            b"GET /Users/{id}/",
            b"api/Users/ann/",
        ):
            self.assertEqual(self.found(data), [], data)


class PublishTest(unittest.TestCase):
    BASE = "https://example.org/v/"

    def setUp(self):
        keep = tempfile.TemporaryDirectory()
        self.addCleanup(keep.cleanup)
        self.top = Path(keep.name)
        self.names = [name.replace("-", "_") for name in tool.catalog(REPO)]
        for system, tag in (("linux", "manylinux_2_28_x86_64"), ("windows", "win_amd64")):
            (self.top / system).mkdir()
            for python in tool.PYTHONS:
                self.wheel(system, f"vector2api-2.0.0b1-{python}-{python}-{tag}.whl")
            for name in self.names:
                self.wheel(system, f"vector2api_{name}-2.0.0b1-py3-none-{'any' if name == 'db' else tag}.whl", system)

    def wheel(self, system, name, text=""):
        with zipfile.ZipFile(self.top / system / name, "w") as archive:
            archive.writestr("vector2/a.py", text)
            archive.writestr("vector2api-2.0.0b1.dist-info/RECORD", "vector2/a.py,,\n")

    def publish(self):
        return tool.publish(REPO, self.top / "linux", self.top / "windows", self.top / "out", self.BASE)

    def test_each_engine_has_the_list_and_its_record(self):
        self.publish()
        files = {one.name: one for one in (self.top / "out/release").glob("*.whl")}
        self.assertEqual(len(files), 2 * len(self.names) - 1)
        engines = list((self.top / "out/index").iterdir())
        self.assertEqual(len(engines), 2 * len(tool.PYTHONS))
        for engine in engines:
            with zipfile.ZipFile(engine) as archive:
                base, *lines = archive.read(tool.LIST).decode().splitlines()
                record = archive.read("vector2api-2.0.0b1.dist-info/RECORD").decode()
            self.assertEqual(base, self.BASE)
            self.assertEqual({line.split("  ")[1]: line.split("  ")[0] for line in lines},
                             {name: tool.hashlib.sha256(one.read_bytes()).hexdigest() for name, one in files.items()})
            self.assertTrue(record.startswith(f"{tool.LIST},sha256=") and record.endswith("vector2/a.py,,\n"))

    def tried(self):
        self.publish()
        tool.publish(REPO, self.top / "linux", self.top / "windows", self.top / "try", "http://127.0.0.1:18499/")
        return self.top / "out", self.top / "try"

    def rewrite(self, wheel, member, data):
        with zipfile.ZipFile(wheel) as old:
            members = [(one, old.read(one)) for one in old.infolist()]
        with zipfile.ZipFile(wheel, "w", zipfile.ZIP_DEFLATED) as new:
            for one, was in members:
                new.writestr(one, data(was) if one.filename == member else was)

    def test_the_tried_wheels_are_the_published_ones_but_for_the_address(self):
        out, tried = self.tried()
        self.assertEqual(tool.same(out, tried), [])
        engine = sorted((tried / "index").iterdir())[0]
        for member, change in (
            ("vector2/a.py", lambda was: was + b"# not the same"),
            (tool.LIST, lambda was: was.replace(b"  vector2api_", b"  other_", 1)),
            ("vector2api-2.0.0b1.dist-info/RECORD", lambda was: was + b"vector2/b.py,,\n"),
        ):
            keep = engine.read_bytes()
            self.rewrite(engine, member, change)
            faults = tool.same(out, tried)
            self.assertEqual(len(faults), 1, faults)
            self.assertIn(member, faults[0])
            engine.write_bytes(keep)

    def test_another_set_of_files_is_not_the_same(self):
        out, tried = self.tried()
        next((tried / "release").glob("vector2api_csv-*")).write_bytes(b"other")
        sorted((tried / "index").iterdir())[0].unlink()
        faults = "\n".join(tool.same(out, tried))
        self.assertIn("vector2api_csv", faults)
        self.assertIn("index", faults)

    def test_a_release_that_is_not_whole_is_refused(self):
        next((self.top / "windows").glob("vector2api_kafka-*")).unlink()
        with self.assertRaisesRegex(SystemExit, "windows: missing .*kafka"):
            self.publish()

    def test_a_python_without_an_engine_is_refused(self):
        next((self.top / "linux").glob("vector2api-*-cp313-*")).unlink()
        with self.assertRaisesRegex(SystemExit, "linux: engines for .*cp314"):
            self.publish()

    def test_two_versions_are_refused(self):
        one = next((self.top / "linux").glob("vector2api_csv-*"))
        one.rename(one.with_name(one.name.replace("2.0.0b1", "2.0.0b2")))
        with self.assertRaisesRegex(SystemExit, "versions"):
            self.publish()



class Guides(unittest.TestCase):
    def test_no_guide_names_a_folder_that_the_scan_of_the_wheels_refuses(self):
        """A module carries the guides as text, so a sample path would stop a release, hours later."""
        docs = Path(__file__).resolve().parents[2] / "docs"
        found = [f"{one.name}: {match.group().decode()}" for one in docs.glob("*.md") if (match := tool.FORBIDDEN.search(one.read_bytes()))]
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
