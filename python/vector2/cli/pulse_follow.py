"""`vector pulse --follow`: one JSON line per second with the live worker samples and the new records.

The VS Code extension reads it for its live logs and its request rate, so one process runs for as
long as the editor watches, instead of a new Python process every second.
"""

import json
import os
import sys
import time
from collections.abc import Callable
from pathlib import Path

from vector2.runtime import pulse_store

INTERVAL = 1.0
_READ = 200
_MOST = 10_000  # the most one read may ask for: the store never keeps more
MISSED = "Some Pulse records were missed: more came than the store keeps ([pulse] retention)."


def follow(folder: Path, *, ticks: int | None = None, sleep: Callable[[float], None] = time.sleep,
           write: Callable[[str], None] | None = None) -> int:
    """Print a frame every second until the reader closes the pipe or `ticks` frames are printed.

    A frame is `{"version": 1, "live": [...], "records": [...], "notice": "..."}`. `records` holds only
    the records that came since the frame before. The first frame skips the records already kept,
    because a record has no time of its own and an old one would read as a new request.
    """
    out = write or _print
    seen: set[tuple[str, int]] | None = None
    last: dict[str, int] = {}  # the highest sequence read of each worker session
    printed = 0
    while ticks is None or printed < ticks:
        notice = ""
        live: list[dict] = []
        fresh: list[dict] = []
        try:
            live = pulse_store.read_live(folder)
            records = pulse_store.read_records(folder, limit=_READ)
            keys = {(record["session"], record["sequence"]) for record in records}
            if seen is not None and len(records) == _READ and not keys & seen:
                # A full read with nothing seen before: more came than one read holds. Read further back.
                records = pulse_store.read_records(folder, limit=_MOST)
                keys = {(record["session"], record["sequence"]) for record in records}
            if seen is not None:
                fresh = [record for record in records if (record["session"], record["sequence"]) not in seen]
                if _missed(fresh, last) or (seen and records and not keys & seen):
                    notice = MISSED
            for record in records:
                last[record["session"]] = max(last.get(record["session"], 0), record["sequence"])
            seen = keys
        except pulse_store.PulseStoreBusy:
            notice = "busy"  # the next frame reads again
        except (pulse_store.PulseStoreError, OSError):
            notice = "Cannot read Pulse records. Check the local database and project permissions."
        try:
            out(json.dumps({"version": 1, "live": live, "records": fresh, "notice": notice},
                           separators=(",", ":")))
        except BrokenPipeError:
            return 0  # the reader has gone
        printed += 1
        if ticks is None or printed < ticks:
            try:
                sleep(INTERVAL)
            except KeyboardInterrupt:
                return 0
    return 0


def _missed(fresh: list[dict], last: dict[str, int]) -> bool:
    """A worker numbers the records it keeps 1, 2, 3, ... A gap after the last one read means that
    some were dropped before they were read: by the worker's ring or by the store's retention."""
    first: dict[str, int] = {}
    for record in fresh:
        first[record["session"]] = min(first.get(record["session"], record["sequence"]), record["sequence"])
    return any(session in last and sequence > last[session] + 1 for session, sequence in first.items())


def _print(line: str) -> None:
    try:
        sys.stdout.write(line + "\n")
        sys.stdout.flush()
    except BrokenPipeError:
        # Point stdout at nothing, so the flush at exit does not fail a second time.
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        raise
