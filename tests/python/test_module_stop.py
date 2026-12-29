"""The stop of an app as a module meets it, and `engine.about/1`. Needs the fixtures
`stopper` and `work` installed and VECTOR2_TEST_STOPPER set; otherwise it is skipped."""

import asyncio
import os
import time
from dataclasses import dataclass

import pytest

if not os.environ.get("VECTOR2_TEST_STOPPER"):
    pytest.skip("VECTOR2_TEST_STOPPER is not set", allow_module_level=True)

from vector2 import App, command, query, unit  # noqa: E402
from vector2._engine import module_ask  # noqa: E402
from vector2.errors import StartupError  # noqa: E402
from conftest import TCP  # noqa: E402


@dataclass(frozen=True)
class Options:
    at_ready: bool = False


def work(method):
    method.__vector_work__ = ("stopper", Options())
    return method


@unit
class Shop:
    @command(public=True)
    async def ping(self) -> str:
        return "pong"

    @work
    async def slow(self) -> None:
        await asyncio.sleep(30)


@unit
class Plain:
    @query(public=True)
    async def about(self) -> list[int | str]:
        return await module_ask("stopper.about/1", (), None, "")


def config(tmp_path, mode: str) -> str:
    log = (tmp_path / "steps.log").as_posix()
    return TCP + f'[limits]\ndrain = 0.5\n[modules]\nuse = ["work", "stopper"]\n[stopper]\nmode = "{mode}"\nlog = "{log}"\n'


def steps(tmp_path) -> list:
    path = tmp_path / "steps.log"
    return path.read_text().split("\n")[:-1] if path.exists() else []


async def test_a_stop_waits_for_work_that_asked_and_still_serves_it(serving, tmp_path):
    async with serving(App(Shop, config=config(tmp_path, "waits"))):
        await asyncio.sleep(0.2)
    found = steps(tmp_path)
    assert found[0].startswith("work ") and "ancel" in found[0].lower(), found
    assert found[1:] == ["peer ok", "call 200", "stored", "closed"], found


async def test_work_that_never_asked_is_dropped(serving, tmp_path):
    start = time.monotonic()
    async with serving(App(Plain, config=config(tmp_path, "never"))):
        pass
    assert time.monotonic() - start < 10
    assert steps(tmp_path) == ["closed"]


async def test_a_module_that_hangs_is_named_and_the_stop_ends(serving, tmp_path, caplog):
    start = time.monotonic()
    async with serving(App(Plain, config=config(tmp_path, "hangs"))):
        pass
    # The limit is 2 s at least, then the close.
    assert 2 <= time.monotonic() - start < 15
    assert steps(tmp_path) == ["stopping", "closed"]
    assert "stopper: did not end its own work" in caplog.text


async def test_a_start_that_fails_half_way_lets_the_work_end(serving, tmp_path):
    with pytest.raises(StartupError):
        async with serving(App(Plain, config=config(tmp_path, "fail-start"))):
            pass
    assert steps(tmp_path) == ["stored", "closed"]


async def test_engine_about_says_what_a_module_may_know(serving, tmp_path):
    async with serving(App(Plain, config=config(tmp_path, "never"))) as (client, _):
        flavor, workers, deadline, max_body, drain, *runs = (await client.call("GET", "/plain/about")).json
    assert (flavor, workers, deadline, max_body, drain) == ("dev", 1, 30_000, 1_048_576, 500)
    # [pulse] is off: agent runs are not recorded, and neither are their texts.
    assert runs == [False, False]
