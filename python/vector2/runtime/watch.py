"""Finds code that holds up the event loop, and says where it is."""

import asyncio
import logging
import sys
import sysconfig
import threading
import time
from pathlib import Path
from types import FrameType

log = logging.getLogger("vector2")

_OURS = str(Path(__file__).parent.parent)
_STDLIB = sysconfig.get_path("stdlib")


class Watchdog:
    """Asks the loop for an answer every `every` seconds. When none comes within
    `limit` seconds, it reports the line where the loop's thread is now. Each
    place is reported at most once a minute."""

    def __init__(self, loop: asyncio.AbstractEventLoop, limit: float = 0.1, every: float = 0.25):
        self._loop = loop
        self._thread_id = threading.get_ident()
        self._limit = limit
        self._every = every
        self._stop = threading.Event()
        self._reported: dict[str, float] = {}
        self._thread = threading.Thread(target=self._watch, name="vector2-watchdog", daemon=True)

    def __enter__(self) -> "Watchdog":
        if self._limit > 0:
            self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._stop.set()

    def _watch(self) -> None:
        while not self._stop.wait(self._every):
            answered = threading.Event()
            try:
                self._loop.call_soon_threadsafe(answered.set)
            except RuntimeError:
                return  # the loop is closed
            if answered.wait(self._limit):
                continue
            frame = sys._current_frames().get(self._thread_id)
            place = _place(frame)
            del frame
            began = time.monotonic()
            while not answered.wait(0.05):
                if self._stop.is_set():
                    return
            if place is not None:
                self._report(place, self._limit + time.monotonic() - began)

    def _report(self, place: str, seconds: float) -> None:
        now = time.monotonic()
        if now - self._reported.get(place, -60) < 60:
            return
        if len(self._reported) >= 1000:
            self._reported.clear()
        self._reported[place] = now
        log.warning(
            "%s held up all requests for at least %d ms. Move the slow call into a function "
            "with @on(blocking), or @on(cpu) for a calculation.",
            place,
            seconds * 1000,
        )


def _place(frame: FrameType | None) -> str | None:
    """The innermost line of application code, or None when there is none."""
    while frame is not None:
        file = frame.f_code.co_filename
        library = file.startswith((_OURS, _STDLIB, "<")) or "site-packages" in file
        if not library:
            return f"{frame.f_code.co_qualname} ({file}:{frame.f_lineno})"
        frame = frame.f_back
    return None
