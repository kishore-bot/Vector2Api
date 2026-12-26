"""Tests for `vector2.devtools.checks.check.check_unit`: handler methods that store on `self`."""

import importlib
import linecache
import sys
import textwrap

import pytest

from vector2.devtools.checks.check import check_unit
from vector2.cli.main import main


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    return tmp_path


def units(folder, source, name="mod"):
    """Write `source` to `folder / f"{name}.py"`, import it, return the module."""
    (folder / f"{name}.py").write_text(textwrap.dedent(source))
    sys.path.insert(0, str(folder))
    return importlib.import_module(name)


def test_plain_assignment(folder):
    mod = units(
        folder,
        """\
from vector2 import query

class Unit:
    @query
    def m(self) -> None:
        self.x = 1
""",
        "mod_plain",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 1
    assert "stores request data in self.x" in findings[0].message


def test_augmented_assignment(folder):
    mod = units(
        folder,
        """\
from vector2 import command

class Unit:
    @command
    def m(self) -> None:
        self.x += 1
""",
        "mod_augment",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 1


def test_tuple_target(folder):
    mod = units(
        folder,
        """\
from vector2 import stream

class Unit:
    @stream
    def m(self) -> None:
        self.a, self.b = 1, 2
""",
        "mod_tuple",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 2
    messages = " ".join(finding.message for finding in findings)
    assert "self.a" in messages and "self.b" in messages


def test_nested_function(folder):
    mod = units(
        folder,
        """\
from vector2 import command

class Unit:
    @command
    def m(self) -> None:
        def inner():
            self.x = 1
""",
        "mod_nested",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 1


def test_method_without_decorator_is_allowed(folder):
    mod = units(
        folder,
        """\
from vector2 import query

class Unit:
    def helper(self):
        self.x = 1
""",
        "mod_helper",
    )
    assert check_unit(getattr(mod, "Unit")) == []


def test_attribute_decorator(folder):
    mod = units(
        folder,
        """\
import vector2
from vector2 import query

class Unit:
    @vector2.query
    def m(self) -> None:
        self.x = 1
""",
        "mod_attribute",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 1


def test_line_number(folder):
    mod = units(
        folder,
        """\
from vector2 import query

class Unit:
    @query
    def m(self) -> None:
        self.x = 1
""",
        "mod_line",
    )
    findings = check_unit(getattr(mod, "Unit"))
    assert len(findings) == 1
    assert findings[0].line == 6
    assert findings[0].file.endswith("mod_line.py")


def test_unit_without_source():
    assert check_unit(type("Made", (), {})) == []


def test_reading_self_is_allowed(folder):
    mod = units(
        folder,
        """\
from vector2 import query

class Unit:
    @query
    def m(self) -> int:
        return self.x
""",
        "mod_read",
    )
    assert check_unit(getattr(mod, "Unit")) == []


def test_the_command(folder, capsys):
    source = """\
from vector2 import App, query, unit

@unit
class Shop:
    @query(public=True)
    async def one(self, id: int) -> int:
        self.last = id
        return id

app = App(Shop)
"""
    (folder / "app.py").write_text(source)
    assert main(["check"]) == 1
    out, err = capsys.readouterr()
    assert err == ""
    assert "app.py:7: Shop.one stores request data in self.last" in out
    assert out.endswith("1 problem\n")
    (folder / "app.py").write_text(source.replace("self.last", "last"))
    sys.modules.pop("app")
    linecache.clearcache()
    assert main(["check"]) == 0
    assert capsys.readouterr().out == "ok\n"
