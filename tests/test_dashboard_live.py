"""Worker heartbeats in the dashboard's local Pulse database."""

import asyncio
import json
import sys
import time

import pytest

from vector2 import App, Db, query, unit
from vector2.runtime import pulse_store


@unit(path="/")
class LiveReport:
    @query(public=True)
    async def report(self, word: str) -> int:
        return len(word)


@unit(path="/")
class LiveDatabase:
    db: Db

    @query(public=True)
    async def exists(self) -> bool:
        return (await self.db._dicts(t"SELECT true AS present"))[0]["present"]


async def _sample(folder, condition):
    async with asyncio.timeout(10):
        while True:
            rows = await asyncio.to_thread(pulse_store.read_live, folder)
            if rows and condition(rows[0]):
                assert len(rows) == 1
                return rows[0]
            await asyncio.sleep(0.025)


async def test_dashboard_reads_live_http3_worker_and_clears_on_stop(tls, tmp_path):
    config = tmp_path / "vector.toml"
    config.write_text("[pulse]\nenabled = true\npersist = true\nsample_every = 1\n")
    app = App(LiveReport, config=config)
    async with app.serve(**tls.files) as server:
        first = await _sample(tmp_path, lambda row: row["served"] == 0)
        assert (await tls.get(server.port, "/report?word=private-http3-value")).status == 200
        # Pulse retains only the latest heartbeat, so the interval with a positive rate can pass between reads.
        live = await _sample(tmp_path, lambda row: row["served"] == 1 and row["in_flight"] == 0
                             and row["queue_depth"] == 0 and row["requests_per_second"] is not None)
        assert live["updated_at"] > first["updated_at"]
        assert live["session"] == first["session"]
        assert live["requests_per_second"] >= 0
        assert live["cpu_percent"] >= 0 and live["rss_bytes"] > 0
        assert live["shed"] == live["cancelled"] == live["dropped"] == live["overwritten"] == 0
        assert live["pool"] is None
        assert "private-http3-value" not in json.dumps(live)
    assert pulse_store.read_live(tmp_path) == []
    records = pulse_store.read_records(tmp_path)
    assert len(records) == 1 and records[0]["session"] == first["session"]


@pytest.mark.parametrize("enabled,persist", [(False, True), (True, False)])
async def test_dashboard_heartbeats_require_opt_in(tls, tmp_path, enabled, persist):
    config = tmp_path / "vector.toml"
    config.write_text(f"[pulse]\nenabled = {str(enabled).lower()}\npersist = {str(persist).lower()}\n")
    async with App(LiveReport, config=config).serve(**tls.files) as server:
        assert (await tls.get(server.port, "/report?word=hello")).status == 200
        assert pulse_store.read_live(tmp_path) == []
    assert not (tmp_path / ".vector" / "pulse.sqlite3").exists()


async def test_dashboard_shows_real_database_pool(tls, database, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    app = App(LiveDatabase, config={"database": database | {"pool": 3}, "pulse": {"enabled": True}})
    async with app.serve(**tls.files) as server:
        assert (await tls.get(server.port, "/exists")).json is True
        sample = await _sample(tmp_path, lambda row: row["served"] == 1)
        assert sample["pool"] == {"capacity": 3, "in_use": 0, "waiting": 0, "oldest_ms": 0, "timeouts": 0}


@pytest.mark.skipif(sys.platform == "win32", reason="Pulse store needs O_NOFOLLOW and POSIX modes (refused on Windows by design)")
def test_dashboard_heartbeat_ttl_limit_and_legacy_store(tmp_path, monkeypatch):
    assert pulse_store.read_live(tmp_path) == []
    pulse_store._write(tmp_path, "0" * 32, [], 20)
    assert pulse_store.read_live(tmp_path) == []

    now = time.time()
    monkeypatch.setattr(pulse_store.time, "time", lambda: now)
    sample = {
        "updated_at": now, "cpu_percent": 10.0, "requests_per_second": 100.0, "rss_bytes": 4096,
        "in_flight": 4, "queue_depth": 2, "served": 50, "shed": 1, "cancelled": 2,
        "dropped": 3, "overwritten": 4,
        "pool": {"capacity": 4, "in_use": 2, "waiting": 1, "oldest_ms": 500, "timeouts": 3},
    }
    for worker in range(1, 66):
        pulse_store._write(tmp_path, f"{worker:032x}", [], 20, live=sample)
    rows = pulse_store.read_live(tmp_path)
    assert len(rows) == 64 and rows[-1]["session"] == f"{64:032x}"
    assert rows[0]["pool"] == sample["pool"]
    with pulse_store._connect(tmp_path, write=False) as db:
        assert db.execute("SELECT COUNT(*) FROM pulse_live").fetchone() == (64,)

    with pytest.raises(pulse_store.PulseStoreError):
        pulse_store._write(tmp_path, "0" * 32, [], 20, live=sample | {"pool": {"dsn": "private"}})
    now += 6
    assert pulse_store.read_live(tmp_path) == []
    fresh = sample | {"updated_at": now}
    pulse_store._write(tmp_path, "0" * 32, [], 20, live=fresh)
    assert pulse_store.read_live(tmp_path) == [{"session": "0" * 32, **fresh}]
