"""Work that nobody calls (a listener, a scheduled job, a webhook) in a class that no
app makes would never run, and its events would be lost without a word. `vector2 run` and
`dev` refuse to start, and `vector2 check` says so. A process of tests may hold a class that
only the app of another test makes: `App.serve` and the test client let it pass.

Needs the modules `sqlite`, `events` and `jobs`."""

import subprocess
import sys
import threading

import pytest

pytest.importorskip("vector2.events")
pytest.importorskip("vector2.jobs")

CONFIG = ('[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "events", "jobs"]\n'
          '[db]\nkind = "sqlite"\nname = "never.db"\n')
APP = '''from dataclasses import dataclass

from vector2 import App, Feature, Send, command, event, service, unit
from vector2.events import listen
from vector2.jobs import job


@event(durable=True, shared=True)
@dataclass
class Paid:
    order: int


@unit
class Orders:
    paid: Send[Paid]

    @command(public=True)
    async def pay(self, order: int) -> None:
        await self.paid(Paid(order))


@service
class Receipts:
%s


%s
'''
LISTEN = "    @listen\n    async def receipt(self, paid: Paid) -> None: ..."
SCHEDULE = '    @job(every="1h")\n    async def sweep(self) -> None: ...'
PLAIN = "    @job\n    async def later(self, order: int) -> None: ..."


def check(folder, work, app):
    (folder / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (folder / "app.py").write_text(APP % (work, app), encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=folder, capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout + done.stderr


@pytest.mark.parametrize(("work", "mark"), [(LISTEN, "@listen"), (SCHEDULE, "@job with a schedule")])
def test_work_of_a_class_that_no_app_makes_is_refused(tmp_path, work, mark):
    code, said = check(tmp_path, work, "app = App(Orders)")
    assert code == 1 and f"is marked {mark}, but the app never makes Receipts, so it never runs" in said, said
    assert "provide=[Receipts]" in said, said


@pytest.mark.parametrize("app", [
    "app = App(Orders, provide=[Receipts])",
    'app = App(Feature(Orders, Receipts, name="orders"))',
])
@pytest.mark.parametrize("work", [LISTEN, SCHEDULE])
def test_a_class_that_the_app_names_is_fine(tmp_path, work, app):
    code, said = check(tmp_path, work, app)
    assert code == 0, said


def test_a_job_without_a_schedule_waits_for_somebody_who_asks_for_it(tmp_path):
    code, said = check(tmp_path, PLAIN, "app = App(Orders)")
    assert code == 0, said


def test_dev_says_it_and_serves_nothing(tmp_path):
    check(tmp_path, LISTEN, "app = App(Orders)")
    dev = subprocess.Popen([sys.executable, "-m", "vector2", "dev", "--port", "0"], cwd=tmp_path, text=True,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    said = []
    # `dev` waits for the next change of a file, so it does not end by itself.
    stop = threading.Timer(40, dev.kill)
    stop.start()
    try:
        for line in dev.stdout:
            said.append(line)
            if "never runs" in line or "ready" in line:
                break
    finally:
        stop.cancel()
        dev.terminate()
        dev.wait(20)
    assert "is marked @listen, but the app never makes Receipts" in "".join(said), said


def test_a_real_start_is_refused_too(tmp_path):
    check(tmp_path, LISTEN, "app = App(Orders)")
    run = [sys.executable, "-m", "vector2", "run", "--flavor", "dev", "--port", "0"]
    done = subprocess.run(run, cwd=tmp_path, capture_output=True, text=True, timeout=60)
    said = done.stdout + done.stderr
    assert done.returncode == 1 and "is marked @listen, but the app never makes Receipts" in said, said


SERVED = """

async def main():
    from vector2 import _loop
    await _loop._command(app, Migrate(), ".", "dev")
    async with app.serve(port=0):
        print("served")


class Migrate:
    left = ["migrate"]

    def next(self):
        return ("db.command/1", "", [self.left.pop()]) if self.left else None

    def done(self, code, text):
        assert code == 0, text


if __name__ == "__main__":
    import asyncio
    asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)
"""


def test_the_app_of_a_test_is_served_beside_a_listener_of_another(tmp_path):
    check(tmp_path, LISTEN, "app = App(Orders)" + SERVED)
    done = subprocess.run([sys.executable, "app.py"], cwd=tmp_path, capture_output=True, text=True, timeout=60)
    assert "served" in done.stdout, done.stdout + done.stderr
