from collections import Counter
import os
import select
import subprocess
import sys
from types import SimpleNamespace

import pytest

from vector2.runtime import profile_cpu


def test_cpu_samples_the_hot_function_in_a_direct_child(tmp_path):
    if sys.platform != "linux":
        pytest.skip("The CPU sampler supports Linux")
    worker = tmp_path / "worker.py"
    worker.write_text(
        "def slow_cpu():\n"
        "    print('ready', flush=True)\n"
        "    total = 0\n"
        "    while True:\n"
        "        total = (total + 1) % 10000\n"
        "slow_cpu()\n",
        encoding="utf-8",
    )
    with subprocess.Popen([sys.executable, str(worker)], stdout=subprocess.PIPE) as child:
        try:
            assert select.select([child.stdout], [], [], 5)[0]
            assert child.stdout.readline() == b"ready\n"
            result = profile_cpu.sample(child.pid, 0.3, project_root=tmp_path)
        finally:
            child.terminate()
    assert result["status"] == "ok"
    assert any("slow_cpu" in stack and count > 0 for stack, count in result["stacks"])
    assert str(worker) not in repr(result)


def test_cpu_refuses_the_callers_own_process():
    assert profile_cpu.sample(os.getpid(), 1) == {"stacks": [], "status": "unavailable"}


def test_cpu_stack_counting_redacts_frames_and_bounds_cardinality(tmp_path, monkeypatch):
    monkeypatch.setattr(profile_cpu, "_MAX_DEPTH", 3)
    monkeypatch.setattr(profile_cpu, "_MAX_STACKS", 3)
    app = str(tmp_path / "app.py")
    external = str(tmp_path.parent / "outside.py")
    site_packages = str(tmp_path / ".venv" / "site-packages" / "library.py")
    hot = [
        (app, 12, "Handler.slow_cpu", None),
        ("~", None, "<native>", None),
        (site_packages, 1223, "private_library_name", None),
        (app, 1200, "truncated_outer_frame", None),
    ]
    cpu_mask = 2
    threads = [
        SimpleNamespace(status=0, frame_info=[(app, 12, "waiting", None)]),
        SimpleNamespace(status=cpu_mask, frame_info=hot),
        SimpleNamespace(status=cpu_mask, frame_info=hot),
        SimpleNamespace(status=cpu_mask, frame_info=[(external, 12, "external_label", None)]),
        SimpleNamespace(status=cpu_mask, frame_info=[(app, 0, "unsafe\nframe", None)]),
        SimpleNamespace(status=cpu_mask, frame_info=[(app, 3, "extra_stack", None)]),
    ]
    counts = Counter()
    profile_cpu._count_stacks(counts, [SimpleNamespace(threads=threads)], cpu_mask, tmp_path)
    assert counts == {
        ("<python>", "<native>", "Handler.slow_cpu"): 2,
        ("<python>",): 2,
        ("<other stacks>",): 1,
    }
