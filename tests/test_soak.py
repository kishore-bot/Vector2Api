import asyncio
from dataclasses import replace
import json
import sys

import pytest
import soak

from soak import ClientReport, CONNECTIONS, DURATION, RSS_PEAK_KIB, Sample, Schedule
from soak import evaluate, parse_client_report
from vector2.core.osfs import selector_loop_factory


def valid_run():
    idle = Sample(0, 40_000, 10, 1, 0, 3, 0, 0, 0, 0, 0)
    rows = [replace(idle, seconds=second, rss_kib=44_000, fds=12, python_tasks=8,
                    h3_connections=8, native_tasks=24, in_flight=4, served=(i + 1) * 1000)
            for i, second in enumerate(Schedule().minutes())]
    drained = replace(idle, seconds=3622, rss_kib=44_002, served=61_020)
    client = ClientReport("h3", DURATION, CONNECTIONS, 60_000, 0, 0)
    return rows, idle, drained, client


def test_healthy_soak_passes_with_concurrent_requests_and_disconnecting_clients():
    rows, idle, drained, client = valid_run()
    rows[-1] = replace(rows[-1], h3_connections=2, native_tasks=5, python_tasks=1, fds=11)
    assert evaluate(rows, idle, drained, client, completion=3621) == []


@pytest.mark.parametrize(("index", "updates", "expected"), [
    (12, {"seconds": 800}, "sample_schedule"),
    (12, {"h3_connections": 7}, "connection_load"),
    (12, {"h3_connections": 9}, "connection_load"),
    (12, {"served": 12_000}, "server_progress"),
    (12, {"fds": 13}, "fd_growth"),
    (12, {"rss_kib": 44_000 + RSS_PEAK_KIB + 1}, "rss_peak"),
    (12, {"cancelled": 1}, "cancelled"),
    (12, {"shed": 1}, "shed"),
    (12, {"refused_connections": 1}, "refused_connections"),
])
def test_single_fault_during_load(index, updates, expected):
    rows, idle, drained, client = valid_run()
    rows[index] = replace(rows[index], **updates)
    assert evaluate(rows, idle, drained, client, completion=3621) == [expected]


@pytest.mark.parametrize(("updates", "expected"), [
    ({"fds": 11}, "fd_growth"),
    ({"python_tasks": 2}, "python_tasks_growth"),
    ({"native_tasks": 4}, "native_tasks_growth"),
    ({"h3_connections": 1}, "connection_drain"),
    ({"in_flight": 1}, "connection_drain"),
])
def test_single_resource_left_after_draining(updates, expected):
    rows, idle, drained, client = valid_run()
    assert evaluate(rows, idle, replace(drained, **updates), client, completion=3621) == [expected]


@pytest.mark.parametrize(("updates", "expected"), [
    ({"seconds": 3599}, "client_report"),
    ({"protocol": None}, "client_report"),
    ({"connections": 7}, "client_report"),
    ({"errors": 1}, "client_errors"),
    ({"exit_code": 3}, "client_errors"),
    ({"verified": 0}, "client_progress"),
    ({"verified": 61_021}, "request_counts"),
])
def test_single_fault_in_client_report(updates, expected):
    rows, idle, drained, client = valid_run()
    assert evaluate(rows, idle, drained, replace(client, **updates), completion=3621) == [expected]


@pytest.mark.parametrize(("updates", "expected"), [
    ({"rss_kib": 56_000}, "rss_drift"),
    ({"python_tasks": 17}, "python_tasks_growth"),
    ({"native_tasks": 33}, "native_tasks_growth"),
])
def test_sustained_late_growth_during_load(updates, expected):
    rows, idle, drained, client = valid_run()
    rows[-6:] = [replace(row, **updates) for row in rows[-6:]]
    assert evaluate(rows, idle, drained, client, completion=3621) == [expected]


def test_small_progressive_rss_growth_below_the_drift_budget():
    rows, idle, drained, client = valid_run()
    rows = [replace(row, rss_kib=row.rss_kib + 35 * i) for i, row in enumerate(rows)]
    assert evaluate(rows, idle, drained, client, completion=3621) == ["rss_sustained_growth"]


def test_progressive_task_growth_below_the_active_request_budget():
    rows, idle, drained, client = valid_run()
    rows = [replace(row, native_tasks=row.native_tasks + i // 12) for i, row in enumerate(rows)]
    assert evaluate(rows, idle, drained, client, completion=3621) == ["native_tasks_growth"]


def test_client_exit_early_and_missing_sample():
    rows, idle, drained, client = valid_run()
    assert evaluate(rows[:-1], idle, drained, client, completion=3599) == [
        "sample_schedule", "client_early_exit"
    ]


def test_client_report_drops_all_unapproved_fields():
    line = {"proto": "h3", "seconds": 3600, "connections": 8, "ok": 12,
            "errors": 1, "first_error": "fixture-private-text"}
    report = parse_client_report(json.dumps(line).encode(), 3)
    assert report == ClientReport("h3", 3600, 8, 12, 1, 3)
    assert "fixture-private-text" not in repr(report)


@pytest.mark.parametrize("payload", [b"{", b"[]", b"\xff", b" " * 16385,
                                    b'{"seconds":3600,"connections":8,"ok":true,"errors":0}'])
def test_malformed_report_is_rejected(payload):
    assert parse_client_report(payload, 0) is None


@pytest.mark.skipif(sys.platform != "linux", reason="The harness reads Linux process metrics.")
@pytest.mark.parametrize("cancel", [False, True])
def test_client_process_is_reaped(monkeypatch, capsys, tmp_path, cancel):
    process = None
    launched = asyncio.Event()
    create_process = asyncio.create_subprocess_exec

    async def launch(*args, **kwargs):
        nonlocal process
        code = "import time; time.sleep(300)" if cancel else "print('x' * 100000)"
        process = await create_process(sys.executable, "-c", code, **kwargs)
        launched.set()
        return process

    _, idle, _, _ = valid_run()
    monkeypatch.setattr(asyncio, "create_subprocess_exec", launch)
    monkeypatch.setattr(soak, "sample", lambda server, seconds: replace(idle, seconds=seconds))
    server = type("Server", (), {"host": "127.0.0.1", "port": 0})()

    async def run():
        async with asyncio.timeout(5):
            task = asyncio.create_task(soak.run_soak(server, tmp_path / "client", tmp_path / "cert"))
            await launched.wait()
            if cancel:
                task.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await task
            else:
                assert "client_report" in await task

    asyncio.run(run(), loop_factory=selector_loop_factory())
    assert process.returncode is not None
    assert "x" * 100 not in capsys.readouterr().out
