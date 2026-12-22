"""JSON output of `vector check --json`, `vector call --json` and `vector explain --json`.

The VS Code extension reads these. Every JSON object has `"version": 1`.
"""

import importlib
import json
import sys
import textwrap

import pytest

import vector2.cli.main as cli
from vector2.cli.main import main

CLEAN = '''\
from dataclasses import dataclass
from vector2 import App, command, query, unit


@dataclass
class Note:
    text: str


@unit
class Notes:
    @query(public=True)
    def echo(self, word: str, times: int = 1) -> list[str]:
        return [word] * times

    @command(public=True)
    async def add(self, note: Note) -> Note:
        return note


app = App(Notes)
'''

# Stores request data on `self`, which every request shares.
BAD = '''\
from vector2 import App, query, unit


@unit
class Counter:
    @query(public=True)
    def bump(self) -> int:
        self.total = 1
        return 1


app = App(Counter)
'''


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    return tmp_path


def write_app(folder, source):
    (folder / "app.py").write_text(textwrap.dedent(source), encoding="utf-8")
    (folder / "docs").mkdir(exist_ok=True)
    sys.path.insert(0, str(folder))
    sys.modules.pop("app", None)
    importlib.import_module("app")


def test_check_json_is_ok_for_a_clean_app(folder, capsys):
    write_app(folder, CLEAN)
    assert main(["docs", "app.py"]) == 0
    capsys.readouterr()
    assert main(["check", "app.py", "--json"]) == 0
    report = json.loads(capsys.readouterr().out)
    assert report == {"version": 1, "ok": True, "findings": []}


def test_check_json_locates_each_problem(folder, capsys):
    write_app(folder, BAD)
    assert main(["check", "app.py", "--json"]) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["version"] == 1
    assert report["ok"] is False
    finding = report["findings"][0]
    assert finding["file"].endswith("app.py")
    assert isinstance(finding["line"], int) and finding["line"] >= 1
    assert "stores request data" in finding["message"]
    assert finding["level"] == "error"


def test_check_text_output_is_unchanged_for_a_clean_app(folder, capsys):
    write_app(folder, CLEAN)
    main(["docs", "app.py"])
    capsys.readouterr()
    assert main(["check", "app.py"]) == 0
    assert capsys.readouterr().out.strip() == "ok"


def test_call_json_wraps_status_time_and_body(folder, monkeypatch, capsys):
    seen = {}

    def fake_call(app, name, values, **options):
        seen.update(name=name, values=values, token=options["token"])
        return 200, '{"id": 481}'

    monkeypatch.setattr(cli, "call", fake_call)
    monkeypatch.setattr(cli, "load_app", lambda path: None)
    cert = folder / "dev.pem"
    cert.write_text("", encoding="utf-8")
    assert main(["call", "Notes.echo", "word=seeds", "--json", "--ca", str(cert)]) == 0
    report = json.loads(capsys.readouterr().out)
    assert report["version"] == 1
    assert report["operation"] == "Notes.echo"
    assert report["status"] == 200
    assert report["body"] == {"id": 481}
    assert report["elapsed_ms"] >= 0
    assert seen == {"name": "Notes.echo", "values": ["word=seeds"], "token": None}


def test_call_json_keeps_a_text_body_and_error_status(folder, monkeypatch, capsys):
    monkeypatch.setattr(cli, "call", lambda app, name, values, **options: (403, "forbidden"))
    monkeypatch.setattr(cli, "load_app", lambda path: None)
    assert main(["call", "Notes.add", "--json", "--ca", "x.pem"]) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["status"] == 403
    assert report["body"] == "forbidden"


def test_explain_json_lists_units_and_operations_with_locations(folder, capsys):
    write_app(folder, CLEAN)
    assert main(["explain", "app.py", "--json"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["version"] == 1
    assert [unit["name"] for unit in info["units"]] == ["Notes"]
    operations = {operation["name"]: operation for operation in info["operations"]}
    assert set(operations) == {"Notes.echo", "Notes.add"}
    echo = operations["Notes.echo"]
    assert echo["unit"] == "Notes"
    assert echo["method"] == "GET"
    assert echo["source"].rsplit(":", 1)[1].isdigit()
    assert echo["params"]["query"] == [
        {"name": "word", "optional": False},
        {"name": "times", "optional": True},
    ]
    assert operations["Notes.add"]["params"]["body"] is True


def test_explain_json_for_one_operation_has_a_version(folder, capsys):
    write_app(folder, CLEAN)
    assert main(["explain", "app.py", "Notes.echo", "--json"]) == 0
    info = json.loads(capsys.readouterr().out)
    assert info["version"] == 1
    assert info["name"] == "Notes.echo"
