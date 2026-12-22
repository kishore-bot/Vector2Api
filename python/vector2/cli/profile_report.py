"""Render bounded profiling results as terminal text and a standalone HTML graph."""

import html
import json
import math
import re
from collections import Counter
from pathlib import Path

_MAX_STACKS = 512
_MAX_DEPTH = 32
_MAX_FRAMES = 2048
_FRAME = re.compile(r"[A-Za-z0-9_:<>.?(){},&*!+\[\]# -]{1,160}")


def _stacks(values):
    rows = Counter()
    if not isinstance(values, list):
        return rows
    for item in values[:_MAX_STACKS]:
        if not isinstance(item, (list, tuple)) or len(item) != 2:
            continue
        frames, count = item
        if type(count) is not int or count <= 0 or not isinstance(frames, (list, tuple)):
            continue
        stack = tuple(frame if isinstance(frame, str) and _FRAME.fullmatch(frame) else "<filtered>"
                      for frame in frames[-_MAX_DEPTH:])
        if stack:
            rows[stack] += count
    return rows


class _Node:
    def __init__(self):
        self.count = 0
        self.children = {}


def _graph(title, stacks):
    root = _Node()
    remaining = _MAX_FRAMES
    for frames, weight in stacks.most_common(_MAX_STACKS):
        parent = root
        parent.count += weight
        for frame in frames:
            child = parent.children.get(frame)
            if child is None:
                if remaining <= 0:
                    break
                remaining -= 1
                child = parent.children[frame] = _Node()
            child.count += weight
            parent = child
    if not root.count:
        return f"<h2>{title}</h2><p>No samples captured.</p>"
    rows = []
    width = 100 / root.count

    def walk(node, x, depth):
        for name, child in sorted(node.children.items(), key=lambda pair: -pair[1].count):
            safe = html.escape(name)
            block = (f'<div class="frame" style="left:{x * width:.6f}%;width:{child.count * width:.6f}%;'
                     f'top:{depth * 22}px" title="{safe} ({child.count})">{safe}</div>')
            rows.append((depth, block))
            walk(child, x, depth + 1)
            x += child.count

    walk(root, 0, 0)
    height = 22 * (1 + max(depth for depth, _ in rows))
    return f'<h2>{title}</h2><div class="graph" style="height:{height}px">' + "".join(
        block for _, block in rows
    ) + "</div>"


def _numeric(value, depth=0):
    """Allow metric numbers and bounded identifier keys in exported summaries."""
    if type(value) in (int, bool) or value is None:
        return value
    if type(value) is float and math.isfinite(value):
        return value
    if isinstance(value, dict) and depth < 4:
        return {key: _numeric(item, depth + 1) for key, item in list(value.items())[:64]
                if isinstance(key, str) and re.fullmatch(r"[a-z][a-z0-9_]{0,47}", key)}
    return None


def write_report(path: Path, mode: str, report: dict):
    """Print the selected profile and create a new HTML result file."""
    if (type(report.get("elapsed_ns")) is not int or report["elapsed_ns"] < 0
            or not isinstance(report.get("latency_ns"), dict) or not isinstance(report.get("runtime"), dict)):
        raise ValueError
    sampled = report.get("python_samples", {})
    if not isinstance(sampled, dict):
        raise ValueError
    python = _stacks(sampled.get("stacks"))
    native = _stacks(report.get("native_stacks"))
    summary = {key: _numeric(report[key]) for key in (
        "elapsed_ns", "process_cpu_ns", "sample_count", "pulse", "runtime", "memory", "io",
        "loop_lag_ns", "workers", "database", "latency_ns",
    ) if key in report}
    if mode == "cpu":
        headline = (f"CPU samples  {sum(python.values())} Python, {sum(native.values())} native checkpoints"
                    if sampled.get("status") != "unavailable" else
                    f"Python sampling unavailable. Native checkpoints  {sum(native.values())}")
    else:
        headline = f"{mode.capitalize()} profile"
    lines = [headline]
    if python:
        for frames, count in python.most_common(8):
            lines.append(f"{count:7}  {' > '.join(frames[-4:])}")
    if native:
        lines.append("Native checkpoint hotspots")
        for frames, count in native.most_common(8):
            lines.append(f"{count:7}  {' > '.join(frames[-4:])}")
    lines.append(json.dumps(summary, indent=2, allow_nan=False))
    spans = Counter({("Request span time in ns", name): values["total_ns"]
                     for name, values in (summary.get("latency_ns") or {}).items()
                     if name != "request" and isinstance(values, dict)
                     and type(values.get("total_ns")) is int and values["total_ns"] > 0})
    fragments = []
    if mode == "cpu":
        fragments.append(_graph("Python on-CPU samples", python))
        fragments.append(_graph("Native checkpoints", native))
    fragments.append(_graph("Aggregate span time, including overlapping spans", spans))
    text = "\n".join(lines)
    with path.open("x", encoding="utf-8") as file:
        file.write('''<!doctype html><html lang="en"><meta charset="utf-8"><title>Vector profile</title>
<style>
body{font:16px system-ui,sans-serif;max-width:74rem;margin:2rem auto;padding:0 1rem;color:#171b22}
h2{font-size:1.2rem;margin-top:2rem}.graph{position:relative;overflow:hidden;background:#f4f4f4}
.frame{box-sizing:border-box;position:absolute;height:21px;background:#ffc788;border:1px solid #997343;
padding:0 4px;font:12px/20px monospace;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.frame:hover{background:#ffbd5e;z-index:1}pre{padding:1rem;background:#f4f4f4;overflow:auto}
</style><h1>Vector profile</h1>''')
        file.write("".join(fragments))
        file.write("<h2>Measurements</h2><pre>" + html.escape(text) + "</pre></html>\n")
    print(text)
