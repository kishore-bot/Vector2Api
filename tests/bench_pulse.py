"""Measure server process CPU under the same HTTP/3 load with Pulse on and off."""

import asyncio
import time
from statistics import median

from conftest import until

from vector2 import App, query, unit
from vector2.runtime.pulse_store import read_records


@unit(path="/")
class Probe:
    @query(public=True)
    def get(self) -> int:
        return 1


async def load(tls, port, count):
    command = tls.curl(port, "/get", "--parallel", "--parallel-max", "8",
                       "--write-out", "\\n%{http_code}", "--max-time", "60")
    command.extend([command[-1]] * (count - 1))
    process = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
    data, _ = await process.communicate()
    assert process.returncode == 0
    assert data.count(b"\n200") == count


async def test_pulse_cost(tls, tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    counts = {name: [] for name in ("off", "errors", "all", "sqlite")}
    samples = 4000
    for order in (("off", "errors", "all"), ("errors", "all", "off"), ("all", "off", "errors")):
        for mode in (*order, "sqlite"):
            options = {"enabled": mode != "off", "persist": mode == "sqlite",
                       "sample_every": int(mode in ("all", "sqlite"))}
            app = App(Probe, config={"pulse": options})
            async with app.serve(**tls.files) as server:
                await load(tls, server.port, 80)
                started = time.process_time()
                await load(tls, server.port, samples)
                await until(lambda: server.stats().served == samples + 80)
            cpu = 1_000_000 * (time.process_time() - started) / samples
            snapshot = server.pulse_snapshot()
            if mode == "sqlite":
                assert read_records(tmp_path, limit=1)[0]["status"] == 200
            counts[mode].append(cpu)
            print(f"{mode} {samples} requests {cpu:.3f} CPU us/request, "
                  f"{snapshot['dropped']} dropped, {snapshot['overwritten']} overwritten")
    baseline = median(counts["off"])
    for mode, values in counts.items():
        cost = median(values)
        print(f"{mode} median {cost:.3f} CPU us/request ({(cost / baseline - 1) * 100:+.1f}%)")
