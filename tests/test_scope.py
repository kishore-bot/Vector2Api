"""Structured concurrency rules, without a server."""

import asyncio
import gc
import time

import pytest

from vector2 import DeadlineExceeded, ScopeError, scope
from vector2.runtime.scope import seconds
from vector2.core.osfs import selector_loop_factory


class Probe:
    """Records how children end."""

    def __init__(self):
        self.ended = []

    async def child(self, name, wait=0.0, error=None):
        try:
            await asyncio.sleep(wait)
            if error:
                raise error
            self.ended.append(name)
            return name
        except asyncio.CancelledError:
            self.ended.append(f"{name} cancelled")
            raise


def run(main, seconds=5):
    async def guarded():
        async with asyncio.timeout(seconds):
            result = await main()
        # Nothing may outlive its scope.
        assert asyncio.all_tasks() == {asyncio.current_task()}
        assert asyncio.current_task().cancelling() == 0
        return result

    return asyncio.run(guarded(), loop_factory=selector_loop_factory())


def test_children_run_together_and_all_finish():
    probe = Probe()

    async def main():
        start = time.perf_counter()
        async with scope() as s:
            a = s.start(probe.child("a", 0.1))
            b = s.start(probe.child("b", 0.1))
            with pytest.raises(RuntimeError, match="still running"):
                _ = a.value
        assert time.perf_counter() - start < 0.18
        return a.value, b.value

    assert run(main) == ("a", "b")


def test_one_failure_cancels_the_others_and_is_raised_as_is():
    probe = Probe()

    async def main():
        with pytest.raises(KeyError, match="boom"):
            async with scope() as s:
                s.start(probe.child("slow", 60))
                s.start(probe.child("bad", 0.01, KeyError("boom")))
                await asyncio.sleep(60)  # the body is stopped too
        assert probe.ended == ["slow cancelled"]

    run(main)


def test_a_child_that_fails_at_once_stops_the_body():
    async def bad():
        raise KeyError("now")

    async def main():
        with pytest.raises(KeyError):
            async with scope() as s:
                s.start(bad())
                late = s.start(asyncio.sleep(60))
                await asyncio.sleep(60)
        assert isinstance(late.error, asyncio.CancelledError)
        with pytest.raises(KeyError):
            async with scope() as s:
                s.start(bad())  # no wait follows
        await asyncio.sleep(0)  # no cancel is left behind

    run(main)


def test_several_failures_are_grouped():
    async def stubborn(error):
        try:
            await asyncio.sleep(60)
        finally:
            raise error

    async def main():
        with pytest.raises(ScopeError) as caught:
            async with scope() as s:
                s.start(stubborn(KeyError("second")))
                s.start(Probe().child("first", 0.01, ValueError("first")))
        assert {type(e) for e in caught.value.exceptions} == {KeyError, ValueError}

    run(main)


def test_an_error_in_the_body_cancels_children():
    probe = Probe()

    async def main():
        with pytest.raises(ZeroDivisionError):
            async with scope() as s:
                s.start(probe.child("a", 60))
                _ = 1 / 0
        assert probe.ended == ["a cancelled"]

    run(main)


def test_waiting_for_a_failed_child_raises_once():
    async def main():
        with pytest.raises(ValueError, match="x"):
            async with scope() as s:
                await s.start(Probe().child("a", 0.01, ValueError("x"))).result()

    run(main)


def test_isolated_failures_stay_in_their_handle():
    probe = Probe()

    async def main():
        async with scope(isolate=True) as s:
            bad = s.start(probe.child("bad", 0.01, KeyError("kept")))
            good = s.start(probe.child("good", 0.05))
        assert good.value == "good"
        assert isinstance(bad.error, KeyError)
        with pytest.raises(KeyError):
            _ = bad.value

    run(main)


def test_deadline_stops_children():
    probe = Probe()

    async def main():
        start = time.perf_counter()
        with pytest.raises(DeadlineExceeded):
            async with scope(deadline="50ms") as s:
                s.start(probe.child("a", 60))
        assert 0.04 < time.perf_counter() - start < 0.5
        assert probe.ended == ["a cancelled"]

    run(main)


def test_an_inner_scope_cannot_outlast_the_outer_one():
    async def inner():
        async with scope(deadline="60s"):
            await asyncio.sleep(60)

    async def main():
        start = time.perf_counter()
        with pytest.raises(DeadlineExceeded):
            async with scope(deadline="50ms") as s:
                s.start(inner())
        assert time.perf_counter() - start < 0.5
        # The deadline ends with its scope.
        async with scope() as s:
            s.start(asyncio.sleep(0.08))

    run(main)


def test_cancel_from_outside_passes_through():
    probe = Probe()

    async def work():
        async with scope(deadline="10s") as s:
            s.start(probe.child("a", 60))

    async def main():
        task = asyncio.create_task(work())
        await asyncio.sleep(0.01)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        assert probe.ended == ["a cancelled"]

    run(main)


def test_cancel_stops_children_without_an_error():
    probe = Probe()

    async def main():
        async with scope() as s:
            s.start(probe.child("a", 60))
            await asyncio.sleep(0.01)
            s.cancel()
        assert probe.ended == ["a cancelled"]

    run(main)


def test_a_scope_is_used_once_and_only_while_open():
    async def main():
        s = scope()
        work = asyncio.sleep(0)
        with pytest.raises(RuntimeError, match="not open"):
            s.start(work)
        async with s:
            pass
        with pytest.raises(RuntimeError, match="only once"):
            async with s:
                pass
        with pytest.raises(RuntimeError, match="not open"):
            s.start(asyncio.sleep(0))

    run(main)


def test_a_thousand_scopes_leave_nothing_behind():
    async def one():
        async with scope(deadline="5s") as s:
            s.start(asyncio.sleep(0))

    async def main():
        for _ in range(100):
            await one()
        gc.collect()
        before = len(gc.get_objects())
        for _ in range(1_000):
            await one()
        gc.collect()
        assert len(gc.get_objects()) - before < 100

    run(main, seconds=60)  # asyncio's debug mode is slow


@pytest.mark.parametrize(
    "text,expected", [("250ms", 0.25), ("2s", 2), ("1.5m", 90), ("1h", 3600), (3, 3)]
)
def test_durations(text, expected):
    assert seconds(text) == expected


@pytest.mark.parametrize("text", ["", "2", "2 s", "-1s", "s", "1d", -1, float("nan")])
def test_bad_durations(text):
    with pytest.raises(ValueError):
        seconds(text)
