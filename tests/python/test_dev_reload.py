"""`vector2 dev`: a save loads only the edited part, and every safety of a fresh
start stays. Each test runs the real command and reads what it prints."""

import contextlib
import json
import os
import queue
import signal
import ssl
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

import pytest

linux = pytest.mark.skipif(sys.platform != "linux", reason="templates are forked on Linux only")

_TLS = ssl.create_default_context()
_TLS.check_hostname = False
_TLS.verify_mode = ssl.CERT_NONE


def feature(name: str, value: str = "1") -> dict[str, str]:
    unit = name.title()
    return {
        f"features/{name}/__init__.py": "",
        f"features/{name}/api.py": f"class {unit}Error(Exception):\n    pass\n",
        f"features/{name}/service.py": f"def value() -> str:\n    return '{value}'\n",
        f"features/{name}/unit.py": f"""
from vector2 import query, unit
from features.{name} import service
from features.{name}.api import {unit}Error


@unit
class {unit}:
    @query(public=True)
    async def value(self) -> str:
        return service.value()
""",
    }


APP = """
from vector2 import App, Feature

from features.orders.unit import Orders
from features.users.unit import Users

app = App(Feature(Orders, name="orders"), Feature(Users, name="users"))
"""


def write(folder: Path, files: dict[str, str]) -> None:
    for name, text in files.items():
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


@pytest.fixture
def project(tmp_path: Path) -> Path:
    write(tmp_path, {"app.py": APP, "vector.toml": "[server]\nhttp_tcp = true\n", "core/__init__.py": "",
                     "core/names.py": "NAME = 'shop'\n", "features/__init__.py": ""})
    write(tmp_path, feature("orders"))
    write(tmp_path, feature("users"))
    return tmp_path


class Dev:
    def __init__(self, folder: Path, *words: str) -> None:
        self.folder = folder
        self.process = subprocess.Popen(
            [sys.executable, "-u", "-m", "vector2", "dev", "app.py", "--port", "0", *words],
            cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, start_new_session=True,
        )
        self.lines: queue.Queue[str] = queue.Queue()
        self.said: list[str] = []
        self.url = ""
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self) -> None:
        for line in self.process.stdout:
            self.lines.put(line.rstrip())

    def until(self, *words: str, seconds: float = 30) -> str:
        """The next line that holds one of the words."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            with contextlib.suppress(queue.Empty):
                line = self.lines.get(timeout=0.1)
                self.said.append(line)
                if line.startswith("ready  "):
                    self.url = line.split()[1]
                if any(word in line for word in words):
                    return line
        raise AssertionError("not said: " + " or ".join(words) + "\n" + "\n".join(self.said))

    def served(self) -> str:
        return self.until("ready  ", "reloaded ", "restarted ")

    def get(self, path: str = "/orders/value") -> str:
        with urllib.request.urlopen(self.url + path, context=_TLS, timeout=10) as reply:
            return json.loads(reply.read())

    def edit(self, name: str, text: str) -> str:
        time.sleep(0.6)  # The templates are made after the answer.
        (self.folder / name).write_text(text)
        return self.served()


@contextlib.contextmanager
def dev(folder: Path, *words: str, wait: str = "ready  "):
    running = Dev(folder, *words)
    try:
        running.until(wait)
        yield running
    finally:
        # On Windows the version ends by itself when its parent is gone.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(running.process.pid, signal.SIGKILL) if os.name == "posix" else running.process.kill()
        running.process.wait()


def service(value: str) -> str:
    return f"def value() -> str:\n    return '{value}'\n"


def members(pid: int) -> list[int]:
    """The living processes of the group that `vector2 dev` leads."""
    found = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            with contextlib.suppress(OSError):
                state, _, group = (entry / "stat").read_text().rsplit(")", 1)[1].split()[:3]
                if int(group) == pid and state != "Z":
                    found.append(int(entry.name))
    return found


def descriptors(pid: int) -> int:
    return len(os.listdir(f"/proc/{pid}/fd"))


def gone(pid: int, seconds: float = 10) -> bool:
    end = time.monotonic() + seconds
    while members(pid) and time.monotonic() < end:
        time.sleep(0.05)
    return not members(pid)


@linux
def test_edits_in_one_feature_and_by_turns(project):
    with dev(project) as run:
        for turn, name in enumerate(["orders", "orders", "users", "orders", "users"]):
            line = run.edit(f"features/{name}/service.py", service(str(turn)))
            assert name in line, line
            assert run.get(f"/{name}/value") == str(turn)
        assert any(line.startswith("reloaded ") for line in run.said), "\n".join(run.said)


@linux
@pytest.mark.parametrize(
    "name, text",
    [
        ("features/orders/api.py", "class OrdersError(Exception):\n    pass\n"),
        ("core/names.py", "NAME = 'other'\n"),
        ("app.py", APP + "\n# again\n"),
        ("vector.toml", "[server]\nhttp_tcp = true\n# again\n"),
    ],
)
def test_an_edit_of_another_kind_is_served(project, name, text):
    with dev(project) as run:
        run.edit(name, text)
        assert run.get() == "1"
        run.edit("features/orders/service.py", service("2"))
        assert run.get() == "2"


@linux
def test_a_syntax_error_keeps_the_old_version_until_it_is_repaired(project):
    with dev(project) as run:
        run.edit("features/orders/service.py", service("2"))
        time.sleep(0.6)
        (project / "features/orders/service.py").write_text("def value(:\n")
        run.until("still serves")
        assert run.get() == "2"
        run.edit("features/orders/service.py", service("3"))
        assert run.get() == "3"


HOOKED = """
import asyncio
from pathlib import Path

from vector2 import App, on_start, on_stop, query, unit

VERSION = "{version}"
LOG = Path(__file__).with_name("hooks.log")


def note(text: str) -> None:
    with LOG.open("a") as log:
        log.write(text + VERSION + " ")


@unit(path="/orders")
class Orders:
    @on_start{options}
    async def warm_up(self) -> None:
        {work}
        note("start")

    @on_stop
    async def leave(self) -> None:
        note("stop")

    @query(public=True)
    async def value(self) -> str:
        return VERSION


app = App(Orders)
"""


def hooked(version: str, work: str = "await asyncio.sleep(0)", options: str = "") -> str:
    return HOOKED.format(version=version, work=work, options=options)


DOWN = 'raise ConnectionRefusedError("the database is down")'


@pytest.fixture
def one_file(tmp_path: Path) -> Path:
    write(tmp_path, {"app.py": hooked("1"), "vector.toml": "[server]\nhttp_tcp = true\n"})
    return tmp_path


@pytest.mark.parametrize("words", [(), ("--full",)])
def test_a_start_hook_that_fails_leaves_the_old_version_serving(one_file, words):
    with dev(one_file, *words) as run:
        time.sleep(0.6)
        (one_file / "app.py").write_text(hooked("2", DOWN))
        line = run.until("still serves", "Nothing is running")
        assert "The version of " in line and "@on_start(alone=True)" in line, "\n".join(run.said)
        assert any("the database is down" in said for said in run.said), "\n".join(run.said)
        assert run.get() == "1"
        run.edit("app.py", hooked("3"))
        assert run.get() == "3"
        # The new one has started before the old one stops; the one that failed did neither.
        assert (one_file / "hooks.log").read_text().split() == ["start1", "start3", "stop1"]


def test_the_old_version_answers_while_a_start_hook_runs(one_file):
    with dev(one_file) as run:
        time.sleep(0.6)
        (one_file / "app.py").write_text(hooked("2", "note('enter'); await asyncio.sleep(3)"))
        end = time.monotonic() + 20
        while "enter2" not in (one_file / "hooks.log").read_text() and time.monotonic() < end:
            time.sleep(0.05)
        assert run.get() == "1"
        # A change during the hook: that version is given up and never serves.
        (one_file / "app.py").write_text(hooked("3"))
        run.served()
        assert run.get() == "3"
        assert "start2" not in (one_file / "hooks.log").read_text()


def test_a_hook_that_is_alone_waits_for_the_old_version_to_end(one_file):
    with dev(one_file) as run:
        run.edit("app.py", hooked("2", options="(alone=True)"))
        assert run.get() == "2"
        assert (one_file / "hooks.log").read_text().split() == ["start1", "stop1", "start2"]
        time.sleep(0.6)
        (one_file / "app.py").write_text(hooked("3", DOWN, options="(alone=True)"))
        run.until("Nothing is running")
        run.edit("app.py", hooked("4", options="(alone=True)"))
        assert run.get() == "4"


@linux
def test_the_address_is_shown_after_a_first_start_that_failed(project):
    (project / "features/orders/service.py").write_text("def value(:\n")
    with dev(project, wait="Nothing is running") as run:
        (project / "features/orders/service.py").write_text(service("2"))
        run.until("ready  ")
        assert run.get() == "2"


@linux
def test_a_new_a_renamed_and_a_deleted_file(project):
    with dev(project) as run:
        (project / "features/orders/more.py").write_text("VALUE = '5'\n")
        run.served()
        run.edit("features/orders/service.py", "from features.orders.more import VALUE\n\n\ndef value():\n    return VALUE\n")
        assert run.get() == "5"
        time.sleep(0.6)
        (project / "features/orders/more.py").rename(project / "features/orders/other.py")
        run.until("still serves")
        run.edit("features/orders/service.py", service("6"))
        assert run.get() == "6"
        (project / "features/orders/other.py").unlink()
        run.served()
        assert run.get() == "6"


@linux
def test_two_edits_at_once_and_an_edit_during_a_start(project):
    with dev(project) as run:
        time.sleep(0.6)
        (project / "features/orders/service.py").write_text(service("2"))
        (project / "features/users/service.py").write_text(service("2"))
        run.served()
        assert (run.get(), run.get("/users/value")) == ("2", "2")
        slow = "import time\ntime.sleep(1)\n" + service("3")
        (project / "features/orders/service.py").write_text(slow)
        time.sleep(0.3)
        (project / "features/orders/service.py").write_text(service("4"))
        run.served()
        assert run.get() == "4"


@linux
def test_a_class_of_an_api_is_one_class_for_both_features(project):
    check = """
from features.users.api import UsersError


def value() -> str:
    from features.users.unit import UsersError as seen
    return str(seen is UsersError)
"""
    with dev(project) as run:
        run.edit("features/orders/service.py", check)
        assert run.get() == "True"
        run.edit("features/orders/service.py", check + "\n# again\n")
        assert run.get() == "True"


@linux
def test_a_library_with_a_thread_means_full_starts_with_a_line(project, tmp_path_factory, monkeypatch):
    libraries = tmp_path_factory.mktemp("libraries")
    (libraries / "threaded.py").write_text(
        "import threading\nthreading.Thread(target=threading.Event().wait, daemon=True).start()\n"
    )
    monkeypatch.setenv("PYTHONPATH", os.pathsep.join([str(libraries), os.environ.get("PYTHONPATH", "")]))
    (project / "core/names.py").write_text("import threaded\n")
    (project / "app.py").write_text("import core.names\n" + APP)
    with dev(project) as run:
        run.until("no fast reload: an import started a thread")
        line = run.edit("features/orders/service.py", service("2"))
        assert line.startswith("restarted ") and "thread" in line, line
        assert run.get() == "2"


@linux
def test_full_starts_a_fresh_process(project):
    with dev(project, "--full") as run:
        line = run.edit("features/orders/service.py", service("2"))
        assert line.startswith("restarted ") and "--full" in line, line


@linux
def test_a_hundred_edits_leave_no_process_and_no_descriptor(project):
    with dev(project) as run:
        for turn in range(4):
            run.edit("features/orders/service.py", service(str(turn)))
        time.sleep(2)
        processes, open_files = len(members(run.process.pid)), descriptors(run.process.pid)
        for turn in range(100):
            (project / "features/orders/service.py").write_text(service(f"n{turn}"))
            run.served()
        time.sleep(2)
        assert run.get() == "n99"
        assert len(members(run.process.pid)) <= processes
        assert descriptors(run.process.pid) <= open_files + 2


@linux
@pytest.mark.parametrize("wait", [0.0, 0.05, 1.5])
def test_ctrl_c_in_each_state_leaves_nothing_and_no_traceback(project, wait):
    with dev(project) as run:
        run.edit("features/orders/service.py", service("2"))
        (project / "features/users/service.py").write_text(service("2"))
        time.sleep(wait)
        os.killpg(run.process.pid, signal.SIGINT)
        run.until("stopped")
        assert gone(run.process.pid)
        assert not any("Traceback" in line for line in run.said), "\n".join(run.said)


@linux
def test_a_killed_parent_takes_every_process_with_it(project):
    with dev(project) as run:
        run.edit("features/orders/service.py", service("2"))
        time.sleep(1.5)
        os.kill(run.process.pid, signal.SIGKILL)
        assert gone(run.process.pid)


def test_a_class_is_declared_without_turning_its_line_into_text_in_python(monkeypatch):
    """A Ctrl+C that fell into `str()` of the line number was printed as "Exception
    ignored in: 7" and was then gone. Here `str()` of the line is that interrupt."""
    from vector2 import App, query, unit

    class Line(int):
        def __str__(self) -> str:
            raise KeyboardInterrupt

    @unit
    class Lined:
        @query(public=True)
        async def value(self) -> int:
            return 1

    Lined.__firstlineno__ = Line(7)
    lost: list[object] = []
    monkeypatch.setattr(sys, "unraisablehook", lost.append)
    App(Lined, config="[server]\nhttp_tcp = true\n")
    assert not lost, lost


@linux
def test_a_ctrl_c_at_any_moment_of_the_declaration_is_never_lost(monkeypatch):
    """The interrupt falls a little later in each round, so over all rounds it meets every
    step of `App(...)`. It must come out as an error each time it fired."""
    from dataclasses import dataclass
    from typing import Annotated

    from vector2 import App, Feature, MaxLen, VectorError, command, query, service, unit

    class Gone(VectorError):
        status = 410
        code = "E_GONE"
        message = "gone"

    @dataclass
    class Order:
        id: int
        text: Annotated[str, MaxLen(10)] = "tea"

    @service
    class Prices:
        def of(self, order: int) -> int:
            return order

    @unit
    class Orders:
        prices: Prices

        @query(public=True, errors=[Gone])
        async def every(self, limit: int = 5) -> list[Order]:
            return []

        @command(public=True)
        async def put(self, order: Order) -> Order:
            return order

    def declare():
        App(Feature(Orders, name="orders"), provide=[Prices], config="[server]\nhttp_tcp = true\n")

    declare()
    began = time.perf_counter()
    for _ in range(20):
        declare()
    once = (time.perf_counter() - began) / 20

    swallowed: list[object] = []
    monkeypatch.setattr(sys, "unraisablehook", swallowed.append)
    met = 0
    with _interrupts() as after:
        for turn in range(1500):
            came = False
            try:
                after(max(once * (turn % 300) / 300, 1e-6))
                declare()
                # Not fired yet: it comes here. In short steps, because another thread may
                # get the signal, which then does not wake this one.
                for _ in range(5000):
                    time.sleep(0.001)
            except KeyboardInterrupt:
                came = True
            except Exception as error:  # noqa: BLE001
                pytest.fail(f"round {turn}: the interrupt became {error!r}")
            met += came
            assert came, (turn, swallowed)
    assert met == 1500 and not swallowed


def test_the_first_ctrl_c_waits_for_the_declaration_and_a_second_one_does_not():
    from vector2 import App, service

    @service
    class Prices:
        pass

    seen: list[int] = []

    def provided(times: int):
        for turn in range(times):
            signal.raise_signal(signal.SIGINT)
            seen.append(turn)
        yield Prices

    before = signal.signal(signal.SIGINT, signal.default_int_handler)
    try:
        for times, reached in [(1, [0]), (3, [0])]:
            seen.clear()
            with pytest.raises(KeyboardInterrupt):
                App(provide=provided(times), config="[server]\nhttp_tcp = true\n")
            assert seen == reached
            assert signal.getsignal(signal.SIGINT) is signal.default_int_handler
    finally:
        signal.signal(signal.SIGINT, before)


@contextlib.contextmanager
def _interrupts():
    """`after(seconds)` sends this process one SIGINT, as Ctrl+C does, from a timer of the
    kernel: no other thread of Python has to run for it."""
    import ctypes

    libc = ctypes.CDLL(None, use_errno=True)
    timer = ctypes.c_void_p()
    # struct sigevent: a value (8 bytes), the signal, SIGEV_SIGNAL (0), up to 64 bytes.
    event = (ctypes.c_int * 16)(0, 0, signal.SIGINT, 0)
    assert libc.timer_create(time.CLOCK_MONOTONIC, event, ctypes.byref(timer)) == 0

    def after(seconds: float) -> None:
        times = (ctypes.c_long * 4)(0, 0, 0, max(int(seconds * 1e9), 1))
        assert libc.timer_settime(timer, 0, times, None) == 0

    # A shell that runs the tests in the background has switched Ctrl+C off.
    before = signal.signal(signal.SIGINT, signal.default_int_handler)
    try:
        yield after
    finally:
        libc.timer_delete(timer)
        signal.signal(signal.SIGINT, before)
