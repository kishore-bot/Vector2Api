"""The installed dashboard command, text snapshots and terminal cleanup."""

import json
import os
import select
import struct
import subprocess
import sys
import time

import pytest
from test_dev import VECTOR

from vector2 import _native
from vector2.devtools.guard import store as guard_store
from vector2.cli.dashboard_data import Dashboard
from vector2.devtools.scaffold.new import new_project
from vector2.runtime import pulse_store


@pytest.fixture
def project(tmp_path):
    new_project("sample", tmp_path)
    return tmp_path / "sample"


@pytest.mark.parametrize("view", ["runtime", "traces", "deps", "database", "security"])
def test_snapshot_is_plain_text_without_live_data(project, view):
    result = subprocess.run([VECTOR, "dashboard", "--once", "--view", view, "--width", "88", "--height", "22"],
                            cwd=project, capture_output=True, text=True, timeout=12)
    assert result.returncode == 0, result.stderr
    assert "Pulse" in result.stdout
    assert "\x1b" not in result.stdout
    second = subprocess.run([VECTOR, "dashboard", "--once", "--view", view, "--width", "88", "--height", "22"],
                            cwd=project, capture_output=True, text=True, check=True, timeout=12)
    assert result.stdout == second.stdout


def test_dashboard_without_a_terminal_explains_snapshot_mode(project):
    result = subprocess.run([VECTOR, "dashboard"], cwd=project, stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, timeout=12)
    assert result.returncode == 1
    assert "--once" in result.stderr


def test_dashboard_renders_safe_labels_and_selects_views():
    payload = {
        "runtime": ["Requests 3.5/s", "Queue 2"],
        "traces": [{"label": "GET /sample", "lines": ["Endpoint 12 ms", "Database 5 ms"]}],
        "deps": ["Orders -> Stock"],
        "database": ["Waiting 1"],
        "security": ["private\x1b[31m-control"],
        "rates": [0, 3500],
    }
    text = [_native.draw_dashboard(json.dumps(payload), view, 100, 24) for view in range(5)]
    for screen, label in zip(text, ("Requests 3.5/s", "GET /sample", "Orders -> Stock", "Waiting 1", "private")):
        assert label in screen
        assert "\x1b" not in screen


def test_graph_commands_read_declarations_without_import(project):
    path = project / "app.py"
    with path.open("a") as script:
        script.write("\nraise RuntimeError('private-marker')\n")
    routes = subprocess.run([VECTOR, "graph", "routes"], cwd=project, capture_output=True,
                            text=True, check=True, timeout=12)
    assert "Hello" in routes.stdout and "greet" in routes.stdout and "GET /hello/greet" in routes.stdout
    deps = subprocess.run([VECTOR, "graph", "deps"], cwd=project, capture_output=True,
                          text=True, check=True, timeout=12)
    assert "private-marker" not in routes.stdout + routes.stderr + deps.stdout + deps.stderr


def test_worker_metrics_and_trace_tree_in_snapshots(project, monkeypatch):
    from time import time

    worker = {
        "session": "a" * 32, "updated_at": time(), "requests_per_second": 8.5,
        "cpu_percent": 12, "rss_bytes": 2**26, "in_flight": 2, "queue_depth": 1,
        "served": 17, "shed": 1, "cancelled": 0, "dropped": 0, "overwritten": 0,
        "pool": {"capacity": 8, "in_use": 2, "waiting": 1, "oldest_ms": 25, "timeouts": 0},
    }
    record = {"route": "/orders/{id}", "status": 200, "outcome": "completed", "duration_ns": 4_000_000,
              "spans": [
                  {"id": 1, "parent": None, "kind": "endpoint", "start_ns": 10, "duration_ns": 3_000_000},
                  {"id": 2, "parent": 1, "kind": "database", "start_ns": 15, "duration_ns": 2_000_000},
              ], "events": [{"parent": 2, "kind": "slow_query", "at_ns": 20}],
              "tenant": 1234567890}
    monkeypatch.setattr(pulse_store, "read_live", lambda _: [worker])
    monkeypatch.setattr(pulse_store, "read_records", lambda _, limit: [record])
    model = Dashboard(project)
    frame = model.frame()
    text = json.loads(frame)
    assert text["rates"] == [8500] and json.loads(model.frame())["rates"] == [8500]
    assert text["traces"][0]["lines"] == [
        "endpoint  3.000 ms", "  database  2.000 ms", "    * slow_query  +0.000 ms",
    ]
    assert worker["session"] not in frame and str(record["tenant"]) not in frame
    for view, needle in [(0, "8.50 req/s"), (1, "slow_query"), (3, "in use 2/8"), (4, "1 request shed")]:
        assert needle in _native.draw_dashboard(frame, view, 100, 24)
    legacy = {key: value for key, value in worker.items() if key != "session"}
    assert pulse_store._valid_live(legacy)
    worker["transport"] = {"http3_connections": 4, "network_tasks": 16}
    assert pulse_store._valid_live(legacy | {"transport": worker["transport"]})
    assert not pulse_store._valid_live(legacy | {"transport": {"http3_connections": -1, "network_tasks": 16}})
    assert "HTTP/3 connections  4    Network tasks  16" in json.loads(model.frame())["runtime"]


@pytest.mark.skipif(sys.platform == "win32", reason="needs a POSIX pseudo-terminal")
def test_tui_navigation_restores_terminal(project):
    import fcntl
    import pty
    import termios

    guard_store.audit(project, "pre", "unknown", "DENY", ["G001"])
    master, slave = pty.openpty()
    process = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 100, 0, 0))
        initial = termios.tcgetattr(slave)
        process = subprocess.Popen([VECTOR, "dashboard"], cwd=project,
                                   stdin=slave, stdout=slave, stderr=slave,
                                   env={**os.environ, "TERM": "xterm-256color"})
        data = bytearray()

        def read_until(marker):
            deadline = time.monotonic() + 8
            while marker not in data:
                left = deadline - time.monotonic()
                assert left > 0 and select.select([master], [], [], left)[0], bytes(data[-500:])
                data.extend(os.read(master, 32768))

        read_until(b"Pulse")
        os.write(master, b"5")
        read_until(b"G001")
        # Ratatui emits cell differences, so add a whole code in previously
        # blank columns. A changed digit alone would not send the full label.
        guard_store.audit(project, "pre", "unknown", "DENY", ["G001", "G005"])
        read_until(b"G005")
        os.write(master, b"q")
        assert process.wait(timeout=8) == 0
        assert termios.tcgetattr(slave) == initial
        read_until(b"\x1b[?1049l")
    finally:
        if process is not None and process.poll() is None:
            process.kill()
            process.wait(timeout=5)
        os.close(master)
        os.close(slave)
