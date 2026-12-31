"""The Pythons of the engine stand in several files, for several tools: they must agree."""

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def read(name: str) -> str:
    return (ROOT / name).read_text(encoding="utf-8")


def test_every_place_names_the_same_pythons():
    project = tomllib.loads(read("pyproject.toml"))["project"]
    named = re.findall(r"\(\((\d), (\d+)\), \"\1\.\2\.\d+-slim-trixie@sha256:[0-9a-f]{64}\"\)", read("engine/cli/src/pythons.rs"))
    pythons = [f"{major}.{minor}" for major, minor in named]
    minors = [int(minor) for _, minor in named]
    assert len(pythons) >= 3 and minors == list(range(minors[0], minors[-1] + 1))
    span = f">={pythons[0]},<3.{minors[-1] + 1}"
    assert project["requires-python"] == span and f'"{span}"' in read("tools/pack/src/metadata.rs")
    said = [one.rpartition(" ")[2] for one in project["classifiers"] if re.search(r":: 3\.\d+$", one)]
    assert said == pythons
    *older, newest = pythons
    build = read("bench/release/build.sh")
    assert f'OLDER="{" ".join(older)}"' in build and f"python{newest}" in build
    tags = ", ".join(f'"cp{one.replace(".", "")}"' for one in pythons)
    assert f"PYTHONS = [{tags}]" in read("bench/release/tool.py")
    for name in ("publish", "windows"):
        flow = read(f".github/workflows/{name}.yml")
        for one in pythons:
            step = f"py{one.replace('.', '')}"
            assert f"id: {step}\n        with:\n          python-version: \"{one}\"" in flow
            assert f"steps.{step}.outputs.python-path" in flow
