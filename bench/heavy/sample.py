"""Every ten seconds: memory and CPU of each worker, of the load client, and the
connections in PostgreSQL. Reads `/proc`, so Linux only."""

import json
import os
import subprocess
import threading
import time

TICKS = os.sysconf("SC_CLK_TCK")
CONNECTIONS = "SELECT count(*) FROM pg_stat_activity WHERE datname='vector' AND pid <> pg_backend_pid();"


def stat(pid: int) -> tuple[int, int] | None:
    """(parent, CPU ticks used), or None when the process is gone."""
    try:
        with open(f"/proc/{pid}/stat", "rb") as file:
            after = file.read().rsplit(b")", 1)[1].split()
    except OSError:
        return None
    return int(after[1]), int(after[11]) + int(after[12])


def rss_mb(pid: int) -> float | None:
    try:
        with open(f"/proc/{pid}/status", encoding="ascii", errors="replace") as file:
            for line in file:
                if line.startswith("VmRSS:"):
                    return round(int(line.split()[1]) / 1024, 2)
    except OSError:
        return None
    return None


def children(parent: int) -> list[int]:
    found = []
    for name in os.listdir("/proc"):
        if name.isdigit() and (one := stat(int(name))) and one[0] == parent:
            found.append(int(name))
    return sorted(found)


class Sampler(threading.Thread):
    def __init__(self, path: str, server: int, database, every: float = 10):
        super().__init__(daemon=True)
        self.path, self.server, self.database, self.every = path, server, database, every
        self.client: int | None = None
        self.done = threading.Event()
        self.used: dict[int, tuple[float, int]] = {}

    def process(self, pid: int) -> dict | None:
        found, memory, now = stat(pid), rss_mb(pid), time.monotonic()
        if found is None or memory is None:
            return None
        before = self.used.get(pid)
        self.used[pid] = (now, found[1])
        cpu = None
        if before and now > before[0]:
            cpu = round(100 * (found[1] - before[1]) / TICKS / (now - before[0]), 1)
        return {"pid": pid, "rss_mb": memory, "cpu": cpu}

    def connections(self) -> int | None:
        try:
            return int(self.database.sql(CONNECTIONS)[0][0])
        except (RuntimeError, subprocess.TimeoutExpired, IndexError, ValueError):
            return None  # the database is away

    def take(self, label: str = "") -> None:
        # `vector2 run` starts the workers as its children; with one worker it is the server.
        pids = children(self.server) or [self.server]
        line = {
            "type": "sample", "t": time.time(), "label": label,
            "workers": [one for pid in pids if (one := self.process(pid))],
            "supervisor": self.process(self.server),
            "client": self.process(self.client) if self.client else None,
            "connections": self.connections(),
        }
        with open(self.path, "a", encoding="utf-8") as file:
            file.write(json.dumps(line) + "\n")

    def run(self) -> None:
        next_at = time.monotonic()
        while not self.done.is_set():
            self.take()
            next_at += self.every
            self.done.wait(max(0.0, next_at - time.monotonic()))
