"""Local Pulse durability, retention, privacy and asynchronous writes."""

import asyncio
import sqlite3
import stat
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager

import pytest

from vector2.runtime import pulse_store
import sys

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="Pulse store needs O_NOFOLLOW and POSIX modes (refused on Windows by design)")

def _record(sequence, *, route="/orders/{id}"):
    return {
        "id": sequence, "sequence": sequence, "route": route, "status": 200,
        "outcome": "completed", "duration_ns": 1000, "tenant": 2**64 - 1,
        "memory_bytes": None, "in_flight": 1,
        "spans": [{"id": 1, "parent": None, "kind": "endpoint", "start_ns": 0,
                   "duration_ns": 1000}],
        "events": [{"parent": 1, "kind": "mark", "at_ns": 100}],
    }


def _source(records):
    def after(cursor):
        return [record for record in records if record["sequence"] > cursor]
    return after


async def _wait_for_records(folder, expected):
    async with asyncio.timeout(3):
        while await asyncio.to_thread(_without_session, folder) != expected:
            await asyncio.sleep(0.01)


def _without_session(folder, **kwargs):
    return [{key: value for key, value in record.items() if key != "session"}
            for record in pulse_store.read_records(folder, **kwargs)]


async def test_pulse_store_periodically_flushes_then_retains_latest(tmp_path):
    first, second, third, fourth = [_record(index) for index in range(1, 5)]
    records = []
    assert pulse_store.read_records(tmp_path) == []
    async with pulse_store.storage(tmp_path, _source(records), 2):
        records.extend([first, second])
        await _wait_for_records(tmp_path, [first, second])
        records.append(third)
        await _wait_for_records(tmp_path, [second, third])
        records.append(fourth)
    assert _without_session(tmp_path) == [third, fourth]
    assert _without_session(tmp_path, limit=1) == [fourth]
    path = tmp_path / ".vector" / "pulse.sqlite3"
    assert stat.S_IMODE(path.stat().st_mode) == 0o600
    assert (path.parent / ".gitignore").read_text().strip() == "*"


async def test_pulse_store_same_sequence_from_independent_workers(tmp_path):
    first = _record(1, route="/first")
    second = _record(1, route="/second")
    async with pulse_store.storage(tmp_path, _source([first]), 2):
        await _wait_for_records(tmp_path, [first])
        async with pulse_store.storage(tmp_path, _source([second]), 2):
            await _wait_for_records(tmp_path, [first, second])
    assert _without_session(tmp_path) == [first, second]
    assert len({item["session"] for item in pulse_store.read_records(tmp_path)}) == 2


async def test_pulse_store_slow_write_stays_off_event_loop(monkeypatch, tmp_path):
    entered = threading.Event()
    release = threading.Event()
    write = pulse_store._write
    thread_id = threading.get_ident()

    def slow_write(*args):
        assert threading.get_ident() != thread_id
        entered.set()
        assert release.wait(3)
        write(*args)

    monkeypatch.setattr(pulse_store, "_write", slow_write)
    record = _record(1)
    async with pulse_store.storage(tmp_path, _source([record]), 2):
        try:
            async with asyncio.timeout(3):
                while not entered.is_set():
                    await asyncio.sleep(0.01)
            assert pulse_store.read_records(tmp_path) == []
        finally:
            release.set()
    assert _without_session(tmp_path) == [record]


async def test_final_flush_retries_a_transient_write_failure(tmp_path, monkeypatch):
    write = pulse_store._write
    failed = False

    def intermittent(*args):
        nonlocal failed
        if args[2] and not failed:
            failed = True
            raise sqlite3.OperationalError("database is locked")
        return write(*args)

    monkeypatch.setattr(pulse_store, "_write", intermittent)
    records = []
    async with pulse_store.storage(tmp_path, _source(records), 2):
        records.append(_record(1))
    assert failed and _without_session(tmp_path) == records


@pytest.mark.parametrize("reader", [pulse_store.read_live, pulse_store.read_records])
def test_pulse_reader_waits_for_exclusive_writer(tmp_path, monkeypatch, reader):
    live = {field: 0 for field in (*pulse_store._LIVE_COUNTS, *pulse_store._LIVE_RATES)}
    live.update(updated_at=time.time(), rss_bytes=None, pool=None)
    pulse_store._write(tmp_path, "0" * 32, [_record(1)], 2, live=live)
    path = tmp_path / ".vector" / "pulse.sqlite3"
    expected = reader(tmp_path)
    busy = threading.Event()
    connect = sqlite3.connect
    pulse_connect = pulse_store._connect

    def connect_without_wait(*args, **kwargs):
        return connect(*args, **(kwargs | {"timeout": 0}))

    @contextmanager
    def observe_busy(*args, **kwargs):
        try:
            with pulse_connect(*args, **kwargs) as db:
                yield db
        except pulse_store.PulseStoreBusy:
            busy.set()
            raise

    # Exercise a real lock where SQLite returns immediately to the reader.
    monkeypatch.setattr(sqlite3, "connect", connect_without_wait)
    monkeypatch.setattr(pulse_store, "_connect", observe_busy)

    with ThreadPoolExecutor(max_workers=1) as executor, closing(sqlite3.connect(path)) as writer:
        writer.execute("BEGIN EXCLUSIVE")
        try:
            result = executor.submit(reader, tmp_path)
            assert busy.wait(3)
        finally:
            writer.rollback()
        assert result.result(timeout=3) == expected


def test_pulse_readers_report_persistent_writer_lock(tmp_path, monkeypatch):
    from vector2.cli.dashboard_data import Dashboard

    monkeypatch.setattr(pulse_store, "_READ_BUSY_SECONDS", 0.02)
    pulse_store._write(tmp_path, "0" * 32, [_record(1)], 2)
    path = tmp_path / ".vector" / "pulse.sqlite3"
    with closing(sqlite3.connect(path)) as writer:
        writer.execute("BEGIN EXCLUSIVE")
        for reader in (pulse_store.read_live, pulse_store.read_records):
            started = time.monotonic()
            with pytest.raises(pulse_store.PulseStoreBusy, match="database is busy"):
                reader(tmp_path)
            assert 0.02 <= time.monotonic() - started < 0.5
        frame = Dashboard(tmp_path).frame()
        assert frame.count("The local Pulse database is busy. Retry in a moment.") == 1
        assert "Check the local Pulse store" not in frame


@pytest.mark.parametrize("code", [sqlite3.SQLITE_CANTOPEN, sqlite3.SQLITE_READONLY_ROLLBACK])
def test_a_reader_tries_again_when_a_writer_just_removed_its_journal(tmp_path, monkeypatch, code):
    pulse_store._write(tmp_path, "0" * 32, [_record(1)], 2)
    connect, tries = sqlite3.connect, []

    def fails_once(*args, **kwargs):
        tries.append(args)
        if len(tries) <= failures:
            error = sqlite3.OperationalError("a bad moment")
            error.sqlite_errorcode = code
            raise error
        return connect(*args, **kwargs)

    monkeypatch.setattr(sqlite3, "connect", fails_once)
    failures = 1
    assert _without_session(tmp_path) == [_record(1)] and len(tries) == 2
    # A file that never opens is still an error, after a bounded time.
    monkeypatch.setattr(pulse_store, "_READ_BUSY_SECONDS", 0.05)
    failures = 10**9
    with pytest.raises(pulse_store.PulseStoreError, match="valid Pulse database"):
        pulse_store.read_records(tmp_path)


def test_a_side_file_that_goes_away_while_it_is_checked_is_no_error(tmp_path, monkeypatch):
    pulse_store._write(tmp_path, "0" * 32, [_record(1)], 2)
    stat_of = pulse_store.os.stat

    def deleted(name, *args, **kwargs):
        if not str(name).endswith("-journal"):
            return stat_of(name, *args, **kwargs)
        found = list(stat_of(pulse_store._NAME, *args, **kwargs))
        found[stat.ST_NLINK] = 0
        return pulse_store.os.stat_result(found)

    monkeypatch.setattr(pulse_store.os, "stat", deleted)
    assert _without_session(tmp_path) == [_record(1)]


@pytest.mark.parametrize("link", ["directory", "symbolic", "hard", "journal"])
async def test_pulse_store_rejects_links(tmp_path, caplog, link):
    local = tmp_path / ".vector"
    outside = tmp_path / "outside"
    if link == "directory":
        outside.mkdir()
        local.symlink_to(outside, target_is_directory=True)
    else:
        local.mkdir()
        outside.write_text("private")
        outside.chmod(0o600)
        candidate = local / "pulse.sqlite3"
        if link == "journal":
            candidate.touch(mode=0o600)
            (local / "pulse.sqlite3-journal").symlink_to(outside)
        elif link == "symbolic":
            candidate.symlink_to(outside)
        else:
            candidate.hardlink_to(outside)
    async with pulse_store.storage(tmp_path, _source([_record(1)]), 2):
        pass
    with pytest.raises(pulse_store.PulseStoreError, match="private, writable"):
        pulse_store.read_records(tmp_path)
    assert "E_PULSE_STORE" in caplog.text
    if link == "directory":
        assert not list(outside.iterdir())
    else:
        assert outside.read_text() == "private"


async def test_pulse_store_rejects_unapproved_fields_in_both_directions(tmp_path, caplog):
    private = "private-marker-for-pulse-test"
    record = _record(1)
    async with pulse_store.storage(tmp_path, _source([record | {"body": private}]), 2):
        pass
    assert pulse_store.read_records(tmp_path) == []
    assert private not in caplog.text

    async with pulse_store.storage(tmp_path, _source([record]), 2):
        pass
    path = tmp_path / ".vector" / "pulse.sqlite3"
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("UPDATE pulse_records SET payload = ?", ('{"body":"' + private + '"}',))
    with pytest.raises(pulse_store.PulseStoreError) as error:
        pulse_store.read_records(tmp_path)
    assert private not in str(error.value)
