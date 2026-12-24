"""JSON output of `vector check --json`, `vector call --json` and `vector explain --json`.

The VS Code extension reads these. Every JSON object has `"version": 1`.
"""

import importlib
import json
import sys
import textwrap
from pathlib import Path
from types import SimpleNamespace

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
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    cert = folder / "dev.pem"
    cert.write_text("", encoding="utf-8")
    assert main(["call", "Notes.echo", "word=seeds", "--json", "--ca", str(cert)]) == 0
    report = json.loads(capsys.readouterr().out)
    assert report["version"] == 1
    assert report["operation"] == "Notes.echo"
    assert report["status"] == 200
    assert report["body"] == {"id": 481}
    assert report["elapsed_ms"] >= 0
    assert report["headers"] == []
    assert seen == {"name": "Notes.echo", "values": ["word=seeds"], "token": None}


def test_call_json_lists_the_answer_headers_in_order(folder, monkeypatch, capsys):
    def fake_call(app, name, values, **options):
        options["answer_headers"].extend([("content-type", "application/json"), ("set-cookie", "a=1"),
                                          ("set-cookie", "b=2")])
        return 200, "{}"

    monkeypatch.setattr(cli, "call", fake_call)
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    assert main(["call", "Notes.echo", "word=x", "--json", "--ca", "x.pem"]) == 0
    report = json.loads(capsys.readouterr().out)
    assert report["headers"] == [["content-type", "application/json"], ["set-cookie", "a=1"], ["set-cookie", "b=2"]]


def test_call_gives_the_native_headers_to_the_caller(monkeypatch):
    from vector2 import App, query, unit
    from vector2.cli import call as call_module

    @unit
    class Pings:
        @query(public=True)
        def ping(self) -> int:
            return 1

    monkeypatch.setattr(call_module._native, "call",
                        lambda *args: (200, [("content-type", "application/json"), ("x-a", "1")], b"1"))
    found: list = []
    status, text = call_module.call(App(Pings), "Pings.ping", [], url="https://localhost:1", data=None,
                                    token=None, ca=None, timeout=1, answer_headers=found)
    assert (status, text) == (200, "1")
    assert found == [("content-type", "application/json"), ("x-a", "1")]


def test_call_json_keeps_a_text_body_and_error_status(folder, monkeypatch, capsys):
    monkeypatch.setattr(cli, "call", lambda app, name, values, **options: (403, "forbidden"))
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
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


def test_explain_json_lists_the_framework_error_codes(folder, capsys):
    write_app(folder, CLEAN)
    assert main(["explain", "app.py", "--json"]) == 0
    codes = {item["code"]: item for item in json.loads(capsys.readouterr().out)["error_codes"]}
    assert codes["E_NOT_FOUND"]["status"] == 404
    assert codes["E_VALIDATION"]["status"] == 400
    assert codes["E_DEADLINE"]["status"] == 504
    framework = {"E_INTERNAL", "E_VALIDATION", "E_FORBIDDEN", "E_NOT_FOUND", "E_CONFLICT", "E_UNAVAILABLE", "E_OVERLOAD", "E_DEADLINE"}
    assert all(codes[name]["meaning"] for name in framework)  # other test modules may add codes


def test_call_load_prints_count_errors_and_percentiles(folder, monkeypatch, capsys):
    statuses = iter([200, 200, 500, 200])
    monkeypatch.setattr(cli, "call", lambda app, name, values, **options: (next(statuses), "{}"))
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    cert = folder / "dev.pem"
    cert.write_text("", encoding="utf-8")
    assert main(["call", "Notes.echo", "word=x", "--load", "4", "--json", "--ca", str(cert)]) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["version"] == 1
    assert report["operation"] == "Notes.echo"
    load = report["load"]
    assert load["count"] == 4
    assert load["errors"] == 1
    assert set(load) == {"count", "errors", "p50_ms", "p95_ms", "max_ms"}
    assert 0 <= load["p50_ms"] <= load["p95_ms"] <= load["max_ms"]


def test_call_load_needs_json(folder, monkeypatch):
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    assert main(["call", "Notes.echo", "--load", "2", "--ca", "x.pem"]) == 1


def test_summarize_durations_uses_nearest_rank():
    from vector2.cli.call import summarize_durations

    values = [float(n) for n in range(1, 21)]  # 1..20 ms
    assert summarize_durations(values) == {"p50_ms": 10.0, "p95_ms": 19.0, "max_ms": 20.0}
    assert summarize_durations([]) == {"p50_ms": 0.0, "p95_ms": 0.0, "max_ms": 0.0}


def test_pulse_route_keeps_only_that_route(monkeypatch, capsys):
    import vector2.runtime.pulse_store as store

    records = [{"route": "/orders/{id}", "id": 1}, {"route": "/health", "id": 2}, {"route": "/orders/{id}", "id": 3}]
    monkeypatch.setattr(store, "read_records", lambda folder, limit: records)
    assert main(["pulse", "--route", "/orders/{id}"]) == 0
    assert [item["id"] for item in json.loads(capsys.readouterr().out)] == [1, 3]


def test_pulse_without_route_prints_every_record(monkeypatch, capsys):
    import vector2.runtime.pulse_store as store

    records = [{"route": "/health", "id": 2}]
    monkeypatch.setattr(store, "read_records", lambda folder, limit: records)
    assert main(["pulse", "--limit", "5"]) == 0
    assert json.loads(capsys.readouterr().out) == records


def test_call_load_counts_a_failed_later_call_as_an_error(folder, monkeypatch, capsys):
    from vector2.core.errors import CliError

    outcomes = iter([200, CliError("connection refused"), 200])

    def fake_call(app, name, values, **options):
        outcome = next(outcomes)
        if isinstance(outcome, Exception):
            raise outcome
        return outcome, "{}"

    monkeypatch.setattr(cli, "call", fake_call)
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    cert = folder / "dev.pem"
    cert.write_text("", encoding="utf-8")
    assert main(["call", "Notes.echo", "--load", "3", "--json", "--ca", str(cert)]) == 1
    load = json.loads(capsys.readouterr().out)["load"]
    assert (load["count"], load["errors"]) == (3, 1)


def test_call_load_stops_with_an_error_when_the_first_call_fails(folder, monkeypatch, capsys):
    from vector2.core.errors import CliError

    def refused(app, name, values, **options):
        raise CliError("connection refused")

    monkeypatch.setattr(cli, "call", refused)
    monkeypatch.setattr(cli, "load_app", lambda path: SimpleNamespace(_config=SimpleNamespace(server=SimpleNamespace(port=8443))))
    cert = folder / "dev.pem"
    cert.write_text("", encoding="utf-8")
    assert main(["call", "Notes.echo", "--load", "3", "--json", "--ca", str(cert)]) == 1
    assert "connection refused" in capsys.readouterr().err


def _follow_records(monkeypatch, reads, live=()):
    import vector2.runtime.pulse_store as store

    batches = iter(reads)
    monkeypatch.setattr(store, "read_records", lambda folder, limit: next(batches))
    monkeypatch.setattr(store, "read_live", lambda folder: list(live))


def _record(session, sequence, route="/items"):
    return {"session": session, "sequence": sequence, "id": sequence, "route": route, "status": 200}


def test_pulse_follow_skips_the_kept_records_then_prints_only_new_ones(monkeypatch):
    from vector2.cli.pulse_follow import follow

    a, b = "a" * 32, "b" * 32
    _follow_records(monkeypatch, [
        [_record(a, 1), _record(a, 2)],
        [_record(a, 1), _record(a, 2), _record(b, 1), _record(a, 3)],
        [_record(a, 3)],
    ], live=[{"session": a, "requests_per_second": 2.0}])
    lines, pauses = [], []
    assert follow(Path("."), ticks=3, sleep=pauses.append, write=lines.append) == 0
    frames = [json.loads(line) for line in lines]
    assert [frame["version"] for frame in frames] == [1, 1, 1]
    assert frames[0]["records"] == []  # the backlog has no time of its own
    assert [(r["session"], r["sequence"]) for r in frames[1]["records"]] == [(b, 1), (a, 3)]
    assert frames[2]["records"] == []
    assert frames[0]["live"][0]["requests_per_second"] == 2.0
    assert pauses == [1.0, 1.0]  # no pause after the last frame


def test_pulse_follow_reads_further_back_and_says_when_records_were_missed(monkeypatch):
    import vector2.cli.pulse_follow as feed
    import vector2.runtime.pulse_store as store

    a = "a" * 32
    kept: list[dict] = []
    # The sequences each worker writes before a tick. 28 and 29 never reach the store (the ring
    # dropped them) before the last tick.
    writes = iter([range(1, 3), range(3, 8), range(8, 28), [30], [31, 32]])

    def read(folder, limit):
        return kept[-limit:]

    def live(folder):
        kept.extend(_record(a, n) for n in next(writes))
        del kept[:-8]  # the store keeps 8, its retention
        return []

    monkeypatch.setattr(feed, "_READ", 3)
    monkeypatch.setattr(store, "read_records", read)
    monkeypatch.setattr(store, "read_live", live)
    lines = []
    feed.follow(Path("."), ticks=5, sleep=lambda _: None, write=lines.append)
    frames = [json.loads(line) for line in lines]
    assert frames[0]["records"] == []
    assert [r["sequence"] for r in frames[1]["records"]] == [3, 4, 5, 6, 7]  # all 5, not the last 3
    assert frames[1]["notice"] == ""
    # 20 came, the store kept 8 of them: all 8 are printed, and the notice says the rest were missed.
    assert [r["sequence"] for r in frames[2]["records"]] == list(range(20, 28))
    assert frames[2]["notice"] == feed.MISSED
    assert [r["sequence"] for r in frames[3]["records"]] == [30] and frames[3]["notice"] == feed.MISSED
    assert [r["sequence"] for r in frames[4]["records"]] == [31, 32] and frames[4]["notice"] == ""


def test_pulse_follow_skips_a_busy_tick_and_reports_a_broken_store(monkeypatch):
    import vector2.runtime.pulse_store as store
    from vector2.cli.pulse_follow import follow

    def busy(folder, limit):
        raise store.PulseStoreBusy()

    monkeypatch.setattr(store, "read_live", lambda folder: [])
    monkeypatch.setattr(store, "read_records", busy)
    lines = []
    follow(Path("."), ticks=1, sleep=lambda _: None, write=lines.append)
    assert json.loads(lines[0]) == {"version": 1, "live": [], "records": [], "notice": "busy"}

    def broken(folder, limit):
        raise store.PulseStoreError("bad")

    monkeypatch.setattr(store, "read_records", broken)
    lines.clear()
    follow(Path("."), ticks=1, sleep=lambda _: None, write=lines.append)
    assert json.loads(lines[0])["notice"].startswith("Cannot read Pulse records")


def test_pulse_follow_stops_when_the_reader_goes(monkeypatch):
    from vector2.cli.pulse_follow import follow

    _follow_records(monkeypatch, [[]] * 5)

    def gone(line):
        raise BrokenPipeError

    assert follow(Path("."), sleep=lambda _: None, write=gone) == 0


def test_pulse_follow_refuses_a_route(capsys):
    assert main(["pulse", "--follow", "--route", "/items"]) != 0
    assert "--route without --follow" in capsys.readouterr().err
