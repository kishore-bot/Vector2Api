"""`[imports] lazy` in vector.toml: a library of the list is loaded at its first use, on
every Python that the engine runs on, and the app is the same app as without the list."""

import os
import subprocess
import sys
from pathlib import Path

import pytest
from test_dev_reload import dev

LISTED = '[server]\nhttp_tcp = true\n\n[imports]\nlazy = ["heavy", "ns.cloud.big", "keys"]\n'

# Libraries: they lie below a folder `site-packages`.
LIBRARIES = {
    "heavy/__init__.py": "class Frame:\n    size = 7\ndef total(x): return x + 1\nsum = 'own sum'\n",
    "heavy/deep.py": "DEEP = 3\n",
    "heavy/other.py": "OTHER = 4\n",
    "ns/cloud/big/__init__.py": "BIG = 5\n",
    "ns/cloud/small.py": "SMALL = 1\n",
    "keys.py": "{}['gone']\n",
    "eager.py": "",
}

APP = {
    "vector.toml": LISTED,
    "unit_of.py": """
import sys

import heavy
import heavy.deep
from heavy import Frame, total as count
from vector2 import query, unit

@unit
class Reports:
    @query(public=True)
    def loaded(self) -> bool:
        return "heavy" in sys.modules

    @query(public=True)
    def total(self) -> int:
        return count(Frame.size) + heavy.deep.DEEP
""",
    "app.py": "import heavy as own\nfrom vector2 import App\nfrom unit_of import Reports\napp = App(Reports)\n",
}


@pytest.fixture
def project(tmp_path: Path) -> Path:
    write(tmp_path / "site-packages", LIBRARIES)
    return write(tmp_path / "app", APP)


def write(folder: Path, files: dict[str, str]) -> Path:
    for name, text in files.items():
        (folder / name).parent.mkdir(exist_ok=True, parents=True)
        (folder / name).write_text(text)
    return folder


def around(folder: Path) -> dict[str, str]:
    paths = [str(folder.parent / "site-packages"), *filter(None, [os.environ.get("PYTHONPATH")])]
    return {**os.environ, "PYTHONPATH": os.pathsep.join(paths)}


def vector2(folder: Path, *words: str) -> tuple[int, str]:
    done = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=folder, env=around(folder),
                          capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


def probe(folder: Path, **files: str) -> str:
    """What these files of the app print while it is loaded. `probe` is the first."""
    write(folder, {f"{name}.py": text for name, text in files.items()})
    app = folder / "app.py"
    app.write_text("import probe\nfrom vector2 import App\nfrom unit_of import Reports\napp = App(Reports)\n")
    code, text = vector2(folder, "check", "app.py")
    assert code == 0, text
    return text


def test_the_first_request_that_needs_it_loads_it(project, monkeypatch):
    monkeypatch.setenv("PYTHONPATH", around(project)["PYTHONPATH"])
    with dev(project) as running:
        said = [running.get(f"/reports/{name}") for name in ("loaded", "total", "loaded", "total")]
    assert said == [False, 11, True, 11]


def test_it_is_the_app_that_it_is_without_the_list(project):
    said = [vector2(project, "explain", "app.py", "--json")]
    (project / "vector.toml").write_text("[server]\nhttp_tcp = true\n")
    said.append(vector2(project, "explain", "app.py", "--json"))
    assert said[0][0] == 0 and said[0] == said[1], said


def test_what_waits_and_what_does_not(project):
    text = probe(
        project,
        probe="""
import sys

def there(*names): return [name for name in names if name in sys.modules]

import waits
print("A", there("heavy", "ns.cloud.big", "ns.cloud.small"))
print("B", waits.big(), there("heavy", "ns.cloud.big"))
print("C", waits.tried, waits.inside(), waits.both(), there("heavy.deep", "heavy.other"))
import base
print("D", base.Mine.size, base.told.__annotations__["x"], base.gone)
""",
        waits="""
if True:
    from ns.cloud import big as large, small
def big(): return large.BIG + small.SMALL
def inside():
    import heavy
    return heavy.Frame.size
try:
    from ns.cloud.big import NOTHING as tried
except ImportError:
    tried = "not there"
import heavy.deep
import heavy.other
def both(): return heavy.deep.DEEP + heavy.other.OTHER
""",
        base="""
from __future__ import annotations
import typing
from heavy import Frame, total, sum
class Mine(Frame):
    pass
def told(x: total): ...
from heavy import total as short
del short
gone = "short" in globals()
assert typing.get_type_hints(told, None) if False else True
""",
    )
    # `tried` stands in a `try`, which must see the error: so its library is loaded.
    assert "A ['ns.cloud.big', 'ns.cloud.small']" in text, text
    assert "B 6 ['ns.cloud.big']" in text, text
    assert "C not there 7 7 ['heavy.deep', 'heavy.other']" in text, text
    assert "D 7 total False" in text, text


def test_a_name_that_waits_behaves_as_any_other(project):
    text = probe(
        project,
        probe="""
import builtins, sys, threading, traceback, typing
import names, taker
print("A", "heavy" in sys.modules)
print("B", names.shadow(), names.sums(), names.sum if False else "", names.lazily())
print("C", taker.Frame.size, taker.starred())
got = []
all = [threading.Thread(target=lambda: got.append(names.size())) for _ in range(8)]
[one.start() for one in all]; [one.join() for one in all]
print("D", got == [7] * 8)
print("E", {k: v.__name__ for k, v in typing.get_type_hints(names.typed).items()})
old, builtins.open = builtins.open, lambda *_: "changed"
print("F", names.opened()); builtins.open = old
for wrong in (names.key, names.missing, names.nothing):
    try: wrong()
    except Exception as error:
        print("G", type(error).__name__, error, "|", traceback.extract_tb(error.__traceback__)[1].line)
""",
        names="""
from heavy import Frame, sum
from heavy import Nope
import heavy as h
import keys
def shadow():
    Frame = "own"
    return Frame
def sums(): return sum
def lazily(): return [Frame.size for _ in range(2)] + [(lambda: h.Frame.size)()]
def size(): return Frame.size
def typed(a: "Frame", b: Frame) -> int: ...
def opened(): return open("x")
def key(): return keys
def missing(): return Nope
def nothing(): return nosuchname
""",
        taker="from names import Frame\nfrom stars import *\ndef starred(): return h.Frame.size\n",
        stars="import heavy as h\n",
    )
    # `from names import Frame` needs it, so it is there.
    for line in ("A True", "B own own sum  [7, 7, 7]", "C 7 7", "D True",
                 "E {'a': 'Frame', 'b': 'Frame', 'return': 'int'}", "F changed"):
        assert line in text, (line, text)
    wrong = [line for line in text.splitlines() if line.startswith("G")]
    assert "gone" in wrong[0], wrong
    assert wrong[1].startswith("G ImportError") and "'Nope'" in wrong[1], wrong
    assert wrong[2].startswith("G NameError name 'nosuchname' is not defined"), wrong


def test_a_file_with_its_own_getattr_stays_as_it_is(project):
    text = probe(
        project,
        probe="import sys, own\nprint('A', 'heavy' in sys.modules, own.anything)\n",
        own="import heavy\ndef __getattr__(name): return 'own ' + name\n",
    )
    assert "A True own anything" in text, text


@pytest.mark.parametrize("name, words", [
    ("heavi", ['[imports] lazy has "heavi", which is not installed. Did you mean heavy?']),
    ("ns.cloud.bigg", ['[imports] lazy has "ns.cloud.bigg", which is not installed.']),
    ("unit_of", ['[imports] lazy has "unit_of", a part of the app.', "Take it out."]),
    ("vector2.db", ['"vector2.db", a part of the engine']),
    ("import heavy", ["which is no name of a module"]),
])
def test_a_wrong_name_stops_the_start(project, name, words):
    (project / "vector.toml").write_text(f'[server]\nhttp_tcp = true\n[imports]\nlazy = ["{name}"]\n')
    code, text = vector2(project, "check", "app.py")
    assert code == 1 and all(word in text for word in words), text


def test_a_wrong_key_stops_the_start(project):
    (project / "vector.toml").write_text('[server]\nhttp_tcp = true\n[imports]\nlasy = ["heavy"]\n')
    code, text = vector2(project, "check", "app.py")
    assert code == 1 and "lasy" in text, text


def test_the_report_says_what_costs_and_what_could_wait(project):
    write(project.parent / "site-packages", {"slow.py": "import time\ntime.sleep(0.2)\n", "used.py": "def mark(x): return x\n"})
    write(project, {
        "unit_of.py": APP["unit_of.py"].replace("import sys\n", "import sys\nimport slow\nfrom ns.cloud import small\nimport used\n")
        .replace("@unit", "@used.mark\n@unit"),
        "vector.toml": LISTED.replace('"keys"', '"keys", "used"'),
    })
    code, text = vector2(project, "check", "app.py", "--imports")
    assert code == 0, text
    lines = text[text.index("Libraries that"):].splitlines()
    assert lines[1].split()[2:] == ["slow", "could", "wait"] and int(lines[1].split()[0]) >= 200, text
    said = {line.split()[2]: " ".join(line.split()[3:]) for line in lines[1:5]}
    assert said == {"slow": "could wait", "heavy": "waits", "ns": "could wait",
                    "used": "in the list, but loaded at the start by unit_of.py:12"}, text
    assert 'lazy = ["heavy", "keys", "ns.cloud", "slow", "used"]' in text, text
    # Nothing of it stays: the app is what it was.
    assert "GET     /reports/total -> Reports.total" in text, text


def test_the_report_in_a_python_that_has_loaded_little(project):
    # In some environments the engine is the first that needs `importlib.util`.
    code = ("import importlib, sys, vector2._engine as engine\nsys.modules.pop('importlib.util', None)\n"
            "vars(importlib).pop('util', None)\nsys.argv = ['vector2', 'check', '--imports']\nsys.exit(engine.main())")
    done = subprocess.run([sys.executable, "-c", code], cwd=project, env=around(project), capture_output=True, text=True, timeout=60)
    assert done.returncode == 0 and "heavy  waits" in done.stdout, done.stdout + done.stderr
