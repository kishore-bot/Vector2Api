"""`vector2 dev --debug` with a real debugger client: breakpoints stop, a long look
at a value costs no request, and the port lives on over a save."""

import contextlib
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

pytest.importorskip("debugpy")

from debug_client import Busy, Debugger  # noqa: E402
from test_dev_reload import dev  # noqa: E402

APP = """
from vector2 import App, blocking, on, query, unit


@unit
class Orders:
    @query(public=True)
    async def one(self, id: int) -> int:
        double = id * 2
        return double  # stop: one

    @query(public=True)
    def plain(self, id: int) -> int:
        triple = id * 3
        return triple  # stop: plain

    @query(public=True)
    @on(blocking)
    def slow(self, id: int) -> int:
        four = id * 4
        return four  # stop: slow


app = App(Orders)
"""
# A deadline that a look at a value passes at once.
CONFIG = "[server]\nhttp_tcp = true\n[limits]\nrequest_deadline = 1\nslow_step = 0.1\n"


def line_of(text: str, words: str) -> int:
    return next(number for number, line in enumerate(text.splitlines(), 1) if words in line)


def free_port() -> int:
    with socket.socket() as one:
        one.bind(("127.0.0.1", 0))
        return one.getsockname()[1]


@pytest.fixture
def project(tmp_path: Path) -> Path:
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text(CONFIG)
    return tmp_path


@contextlib.contextmanager
def debugger(port: int):
    one = Debugger(port)
    try:
        yield one
    finally:
        one.close()


def asked(running, path: str) -> tuple[threading.Thread, list]:
    """The request on its own thread, and where its answer will be."""
    box: list = []

    def ask() -> None:
        try:
            box.append(running.get(path))
        except Exception as error:  # noqa: BLE001 the test reads it
            box.append(error)

    thread = threading.Thread(target=ask, daemon=True)
    thread.start()
    return thread, box


def refused(port: int) -> bool:
    with socket.socket() as one:
        return one.connect_ex(("127.0.0.1", port)) != 0


def test_breakpoints_stop_and_a_long_look_costs_no_request(project: Path) -> None:
    port = free_port()
    with dev(project, "--debug", str(port)) as running:
        assert any(f"debugger  waiting on 127.0.0.1:{port}" in line for line in running.said), running.said
        with debugger(port) as one:
            assert one.attach(project / "app.py", line_of(APP, "stop: one"), line_of(APP, "stop: plain"),
                              line_of(APP, "stop: slow")) == [True] * 3
            running.until("debugger  connected")
            for path, name, value, answer in [("/orders/one", "one", "double", 10), ("/orders/plain", "plain", "triple", 15),
                                              ("/orders/slow", "slow", "four", 20)]:
                thread, box = asked(running, f"{path}?id=5")
                stopped, function, values = one.stopped()
                assert (function, values["id"], values[value]) == (name, "5", str(answer))
                time.sleep(2.5)
                one.go_on(stopped)
                thread.join(20)
                assert box == [answer]
            one.leave()
        # Without the debugger the app goes on.
        assert running.get("/orders/one?id=1") == 2
        time.sleep(0.5)
        while not running.lines.empty():
            running.said.append(running.lines.get())
    assert not [line for line in running.said if "held up" in line], running.said


def test_a_save_keeps_the_port_and_a_mistake_keeps_the_old_version(project: Path) -> None:
    port, file = free_port(), project / "app.py"
    with dev(project, f"--debug={port}") as running:
        with debugger(port) as one:
            one.attach(file, line_of(APP, "stop: one"))
            thread, _ = asked(running, "/orders/one?id=5")
            one.stopped()
            # A save while the app is held: the new version comes all the same.
            text = APP.replace("id * 2", "id * 4")
            assert "restarted" in running.edit("app.py", text)
            assert one.until_end()
            thread.join(20)
        with debugger(port) as one:
            one.attach(file, line_of(text, "stop: one"))
            thread, box = asked(running, "/orders/one?id=5")
            stopped, _, values = one.stopped()
            assert values["double"] == "20"
            one.go_on(stopped)
            thread.join(20)
            assert box == [20]
        time.sleep(0.6)
        file.write_text(text + "\nraise RuntimeError('a mistake')\n")
        running.until("still running")
        assert running.get("/orders/one?id=1") == 4
        assert not refused(port)


def test_a_debugger_that_crashed_or_holds_the_port_costs_no_app(project: Path) -> None:
    port, file = free_port(), project / "app.py"
    with dev(project, f"--debug={port}") as running:
        with debugger(port) as one:
            one.attach(file, line_of(APP, "stop: one"))
            running.until("debugger  connected")
            thread, box = asked(running, "/orders/one?id=5")
            one.stopped()
        # Gone without a word, while the app was held.
        thread.join(20)
        assert box == [10] and running.get("/orders/one?id=1") == 2
        # debugpy 1.8.23 takes no client any more when one comes in the half second after
        # another crashed: it still writes to that one. No editor starts again that fast.
        time.sleep(1)
        # A client that does not hang up when the app has ended keeps the port.
        end = time.monotonic() + 20
        while True:
            one = Debugger(port, stubborn=True)
            try:
                one.attach(file, line_of(APP, "stop: one"))
                break
            except Busy:
                one.close()
                assert time.monotonic() < end
                time.sleep(0.1)
        with contextlib.closing(one):
            time.sleep(0.6)
            file.write_text(APP.replace("id * 2", "id * 4"))
            running.until("runs without a debugger")
            running.served()
            assert running.get("/orders/one?id=1") == 4


def test_wait_stops_before_the_app_is_loaded(project: Path) -> None:
    port, file = free_port(), project / "app.py"
    text = APP + "\nAT_THE_START = 7  # stop: start\n"
    file.write_text(text)
    with dev(project, "--debug", str(port), "--debug-wait", wait="before the app is loaded") as running:
        with debugger(port) as one:
            one.attach(file, line_of(text, "stop: start"))
            stopped, function, _ = one.stopped()
            assert function == "<module>"
            one.go_on(stopped)
            running.served()
        assert running.get("/orders/one?id=1") == 2


def said(folder: Path, *words: str) -> tuple[int, str]:
    done = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=folder, capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


def test_a_taken_port_and_run_are_refused(project: Path) -> None:
    with socket.socket() as taken:
        taken.bind(("127.0.0.1", 0))
        taken.listen()
        port = taken.getsockname()[1]
        code, text = said(project, "dev", "app.py", "--port", "0", "--debug", str(port))
        assert code == 1 and str(port) in text and "vector2 dev --debug" in text, text
    code, text = said(project, "run", "app.py", "--debug")
    assert code != 0 and "--debug works in dev only" in text, text


HIDDEN = """
import importlib.util, runpy, sys
find = importlib.util.find_spec
# As if it was not installed, unless the folder of an editor is in the path.
importlib.util.find_spec = lambda name, *more: (
    None if name == "debugpy" and "an_editor" not in sys.path else find(name, *more))
sys.argv = ["vector2", "dev", "none.py", "--port", "0", "--debug=PORT"]
runpy.run_module("vector2", run_name="__main__")
"""


def test_without_the_package_it_says_what_to_install(project: Path) -> None:
    code = HIDDEN.replace("PORT", str(free_port()))
    done = subprocess.run([sys.executable, "-c", code], cwd=project, capture_output=True, text=True, timeout=60)
    assert done.returncode == 1 and "uv pip install debugpy" in done.stderr, done.stderr
    # With the folder of an editor it goes on, here to a folder that is not there.
    code = code.replace("none.py", "nowhere/app.py")
    done = subprocess.run([sys.executable, "-c", code], cwd=project, capture_output=True, text=True, timeout=60,
                          env={**os.environ, "VECTOR2_DEBUGPY": "an_editor"})
    assert done.returncode == 1 and "debugpy" not in done.stderr and "nowhere" in done.stderr, done.stderr


def test_without_the_option_nothing_listens(project: Path) -> None:
    with dev(project) as running:
        assert running.get("/orders/one?id=1") == 2
        assert not [line for line in running.said if "debugger" in line]
        with contextlib.suppress(OSError), socket.create_connection(("127.0.0.1", 5678), 1):
            pytest.skip("another program has 5678")


HANDED = """
from vector2 import App, query, repo, unit
from vector2.db import Model, db, find, key


class Task(Model, table="debug_task"):
    id: int = key()
    name: str


@repo
class Tasks:
    @db
    def all(self) -> list[Task]:
        return find(Task, order=Task.id)


@unit
class Board:
    tasks: Tasks

    @query(public=True)
    async def every(self) -> list[Task]:
        return await self.tasks.all()  # stop: every


app = App(Board)
"""


def test_a_route_that_only_hands_on_stops_too(tmp_path: Path) -> None:
    if not os.environ.get("VECTOR2_TEST_NOTIFY"):
        pytest.skip("needs the module sqlite (tests/fixtures.sh)")
    (tmp_path / "app.py").write_text(HANDED)
    (tmp_path / "vector.toml").write_text(
        '[server]\nhttp_tcp = true\n[db]\nkind = "sqlite"\nname = "tasks.db"\n[modules]\nuse = ["db", "sqlite"]\n')
    code, text = said(tmp_path, "explain", "app.py")
    assert code == 0 and "without Python" in text, text
    port = free_port()
    with dev(tmp_path, f"--debug={port}") as running:
        assert "debugger  run in Python only while you debug: Board.every" in running.said, running.said
        with debugger(port) as one:
            one.attach(tmp_path / "app.py", line_of(HANDED, "stop: every"))
            thread, box = asked(running, "/board/every")
            stopped, function, _ = one.stopped()
            assert function == "every"
            one.go_on(stopped)
            thread.join(20)
            assert box == [[]]
