"""Profile a real development worker with deliberately slow handlers."""

import json
import re
import select
import subprocess
import sys
import time
from pathlib import Path

import pytest
from test_dev import VECTOR

from vector2.cli.profile_report import write_report
from vector2.cli.profile import _stop, _wait_exit

LINUX_ONLY = pytest.mark.skipif(sys.platform == "win32", reason="vector profile needs Linux")
PROJECT = '''\
import asyncio
import time
from pathlib import Path

from vector2 import App, pulse, query, unit

allocations = []
lock = asyncio.Lock()

def deliberate_hotspot():
    end = time.perf_counter() + 0.12
    total = 0
    while time.perf_counter() < end:
        total += sum(i * i for i in range(400))
    return total

@unit(path="/")
class Load:
    @query(public=True)
    def hot(self, text: str) -> bool:
        pulse.mark(text)
        deliberate_hotspot()
        allocations.append(bytes(128 * 1024))
        return True

    @query(public=True)
    async def wait(self) -> bool:
        with pulse.measure("lock_wait"):
            await lock.acquire()
        try:
            await asyncio.sleep(0.03)
        finally:
            lock.release()
        with pulse.measure("file"):
            Path("data.txt").read_bytes()
        return True

app = App(Load, config={})
'''


def _line(pipe):
    assert select.select([pipe], [], [], 20)[0], "expected profiler to announce its loopback listener"
    return pipe.readline()


@LINUX_ONLY
@pytest.mark.parametrize("mode", ["cpu", "memory", "concurrency", "io"])
def test_real_worker_reports_the_slow_workload(tmp_path, mode):
    (tmp_path / "app.py").write_text(PROJECT)
    (tmp_path / "data.txt").write_text("private-file-data")
    output = tmp_path / "profile.html"
    with subprocess.Popen(
        [VECTOR, "profile", mode, "--seconds", "2", "--output", output],
        cwd=tmp_path, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        bufsize=1,
    ) as process:
        try:
            addr = _line(process.stdout)
            assert addr.startswith("Profiling https://127.0.0.1:")
            cert = process.stdout.readline().removeprefix("TLS certificate  ").strip()
            port = re.search(r":(\d+) for", addr)[1]
            root = f"https://127.0.0.1:{port}"
            call = ["curl", "--http3-only", "--cacert", cert, "--max-time", "4", "-sSf"]
            for path in ["/hot?text=private-input"] * 4 + ["/wait"] * 3:
                result = subprocess.run(call + [root + path], capture_output=True, timeout=6)
                assert result.returncode == 0, result.stderr
            out, err = process.communicate(timeout=10)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=4)
    assert process.returncode == 0, out + err
    html = output.read_text()
    assert "private-" not in out + err + html
    decoder = json.JSONDecoder()
    report, _ = decoder.raw_decode(out[out.index("\n{\n") + 1:])
    assert report["runtime"]["served"] >= 7
    assert report["latency_ns"]["endpoint"]["max_ns"] >= 100_000_000
    assert report["latency_ns"]["file"]["count"] == report["latency_ns"]["lock_wait"]["count"] == 3
    assert report["elapsed_ns"] >= 1_900_000_000
    assert "Aggregate span time" in html
    summary = f"{mode} served={report['runtime']['served']} endpoint_max_ns={report['latency_ns']['endpoint']['max_ns']}"
    if mode == "cpu":
        assert "deliberate_hotspot" in html
        assert "v2_transport::" in html
        summary += " " + out.splitlines()[0]
    elif mode == "memory":
        assert report["memory"]["python_traced_delta_bytes"] >= 500_000
        summary += f" python_growth_bytes={report['memory']['python_traced_delta_bytes']}"
    elif mode == "concurrency":
        assert report["loop_lag_ns"]["max_ns"] > 50_000_000
        summary += f" max_loop_lag_ns={report['loop_lag_ns']['max_ns']}"
    else:
        assert report["io"]["rchar"] > 0
        summary += f" file_spans={report['latency_ns']['file']['count']}"
    print(summary)


@LINUX_ONLY
def test_profile_output_does_not_replace_existing_file(tmp_path):
    output = tmp_path / "profile.html"
    output.write_text("keep")
    result = subprocess.run([VECTOR, "profile", "cpu", "--output", output], cwd=tmp_path,
                            capture_output=True, timeout=8)
    assert result.returncode == 1 and output.read_text() == "keep"


def test_profile_renderer_filters_markup_and_bounds_stacks(tmp_path, capsys):
    output = tmp_path / "profile.html"
    write_report(output, "cpu", {
        "elapsed_ns": 1, "latency_ns": {},
        "python_samples": {"stacks": [
            [],
            (["Test.good", '<script>alert("private")</script>'], 3),
            (["Old"] * 45 + ["Hot.leaf"], 1),
        ], "status": "ok"},
        "native_stacks": [(["v2_transport::http3::request"], 1)],
        "runtime": {"served": 2, "secret": "private"},
    })
    assert "private" not in output.read_text() + capsys.readouterr().out
    assert "&lt;filtered&gt;" in output.read_text()
    assert "Hot.leaf" in output.read_text()


def test_empty_profile_cannot_publish_a_report(tmp_path):
    output = tmp_path / "profile.html"
    with pytest.raises(ValueError):
        write_report(output, "cpu", {})
    assert not output.exists()


@LINUX_ONLY
def test_worker_group_cleanup_after_leader_exits(tmp_path):
    command = ("import subprocess, sys; from pathlib import Path; "
               "p = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)']); "
               "Path('child.pid').write_text(str(p.pid))")
    process = subprocess.Popen([sys.executable, "-I", "-c", command], cwd=tmp_path, start_new_session=True)
    try:
        assert _wait_exit(process)
        child = int((tmp_path / "child.pid").read_text())
    finally:
        _stop(process)
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        try:
            status = Path(f"/proc/{child}/stat").read_text().rsplit(") ", 1)[1].split()[0]
        except (FileNotFoundError, ProcessLookupError):
            # procfs can open the entry before the child exits and fail on read.
            return
        if status == "Z":
            return
        time.sleep(0.02)
    pytest.fail("profiling worker left a running child")


@pytest.mark.skipif(sys.platform != "win32", reason="the Windows answer of vector profile")
def test_profile_says_it_needs_linux_on_windows(tmp_path):
    result = subprocess.run([VECTOR, "profile", "cpu", "--seconds", "1"], cwd=tmp_path,
                            capture_output=True, text=True, timeout=60)
    assert result.returncode == 1, result.stdout + result.stderr
    assert "vector profile needs Linux" in result.stderr and "Traceback" not in result.stderr
