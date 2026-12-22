"""Pulse records over HTTP/3 and its local reporting API."""

import asyncio
import json
import subprocess

import pytest
from conftest import until
from test_dev import VECTOR

from vector2 import App, Caller, Db, Model, key, pulse, query, unit
from vector2.config.settings import Config
from vector2.core.errors import StartupError
from vector2.data.db import open_db
from vector2.runtime.pulse_store import read_records


@unit(path="/")
class Reports:
    @query(path="/{number}")
    def report(self, number: int, wanted: str) -> int:
        pulse.mark(wanted)
        return number

    @query(public=True)
    async def slow(self) -> bool:
        await asyncio.sleep(0.03)
        return True

    @query(public=True)
    def blow_up(self) -> bool:
        raise RuntimeError("private-exception-value")


class PulseItem(Model):
    id: int = key()
    label: str


@unit(path="/")
class Items:
    db: Db
    recent = query(PulseItem, public=True).newest().page(4)

    @query(public=True)
    async def counted(self, word: str) -> int:
        pulse.mark(word)
        rows = await self.db.all(query(PulseItem).where(PulseItem.label == word), cache="2s")
        return len(rows)


async def test_traces_filter_request_values_and_tenant_identity(tls):
    app = App(Reports, config={"pulse": {"enabled": True, "persist": False, "sample_every": 1}},
              tokens={"private-bearer": Caller("private-tenant", "private-user"),
                      "same-tenant": Caller("private-tenant", "different-user")})
    async with app.serve(**tls.files) as server:
        for token in ("private-bearer", "same-tenant"):
            assert (await tls.get(server.port, "/987654?wanted=private-query", token)).status == 200
        assert (await tls.get(server.port, "/987654?wanted=private-query", "wrong-token")).status == 401
        assert (await tls.get(server.port, "/private-path?wanted=private-query", "same-tenant")).status == 400
        assert (await tls.get(server.port, "/blow-up")).status == 500
        await until(lambda: len(server.pulse_snapshot()["records"]) >= 5)
        snapshot = server.pulse_snapshot()
    records = snapshot["records"]
    assert sorted(item["status"] for item in records) == [200, 200, 400, 401, 500]
    assert snapshot["runtime"]["served"] == 5
    good = [item for item in records if item["status"] == 200]
    assert good[0]["tenant"] is not None and good[0]["tenant"] == good[1]["tenant"]
    assert all(any(event["kind"] == "mark" for event in item["events"]) for item in good)
    assert all({span["kind"] for span in item["spans"]} >= {"endpoint"} for item in good)
    assert all(item["duration_ns"] > 0 for item in records)
    serialized = json.dumps(snapshot)
    for value in ("private-", "987654", "same-tenant", "wrong-token", "different-user"):
        assert value not in serialized


async def test_slow_and_errors_retained_and_ring_bounded(tls):
    app = App(Reports, config={"pulse": {"enabled": True, "persist": False, "capacity": 2, "slow_ms": 15}},
              tokens={"local": Caller("blue")})
    async with app.serve(**tls.files) as server:
        for _ in range(2):
            await tls.get(server.port, "/1?wanted=hello", "local")
        assert (await tls.get(server.port, "/slow")).status == 200
        assert (await tls.get(server.port, "/unknown/one")).status == 404
        assert (await tls.get(server.port, "/unknown/two")).status == 404
        await until(lambda: server.pulse_snapshot()["overwritten"] >= 1)
        state = server.pulse_snapshot()
        assert [item["status"] for item in state["records"]] == [404, 404]
        assert state["overwritten"] >= 1


async def test_pulse_disabled_by_default(tls):
    app = App(Reports, config={}, tokens={"local": Caller("blue")})
    async with app.serve(**tls.files) as server:
        await tls.get(server.port, "/slow")
        assert server.pulse_snapshot()["records"] == []


async def test_native_page_database_and_nested_cache_spans(database, tls):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(PulseItem)
        await db.add(PulseItem(label="private-row"))
    app = App(Items, config={"database": database,
                            "pulse": {"enabled": True, "persist": False, "sample_every": 1}})
    async with app.serve(**tls.files) as server:
        for path in ("/recent", "/counted?word=private-row"):
            assert (await tls.get(server.port, path)).status == 200
        await until(lambda: len(server.pulse_snapshot()["records"]) >= 2)
        snap = server.pulse_snapshot()
    assert snap["pool"] is not None
    native, python = snap["records"]
    assert "database" in {span["kind"] for span in native["spans"]}
    cache = next(span for span in python["spans"] if span["kind"] == "cache")
    assert any(span["kind"] == "database" and span["parent"] == cache["id"] for span in python["spans"])
    assert "private-row" not in json.dumps(snap)


async def test_sqlite_export_and_cli(tmp_path, tls):
    config = tmp_path / "vector.toml"
    config.write_text("[pulse]\nenabled = true\nsample_every = 1\n")
    app = App(Reports, config=config, tokens={"local": Caller("blue")})
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/1?wanted=private-value", "local")).status == 200
        await until(lambda: bool(server.pulse_snapshot()["records"]))
    records = read_records(tmp_path)
    assert len(records) == 1 and records[0]["status"] == 200
    assert len(records[0]["session"]) == 32
    result = subprocess.run([VECTOR, "pulse", "--limit", "1"], cwd=tmp_path, text=True,
                            capture_output=True, check=True, timeout=10)
    assert json.loads(result.stdout) == records
    assert "private-value" not in result.stdout + result.stderr


@pytest.mark.parametrize("bad", [{"capacity": 0}, {"retention": 10001}, {"sample_every": -1}, {"slow_ms": -1}])
def test_limits_checked_at_startup(bad):
    with pytest.raises(StartupError):
        Config({"pulse": bad})
