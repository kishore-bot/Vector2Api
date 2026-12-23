"""Builds the image from the `vector new --docker` Dockerfile, when docker or podman is installed.

Skipped when neither engine is on the machine, or when `uv` is missing to build the wheel.
"""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from vector2.web.docker import DOCKERFILE, DOCKERIGNORE

ENGINE = shutil.which("docker") or shutil.which("podman")
ROOT = Path(__file__).resolve().parents[1]


@pytest.mark.skipif(ENGINE is None, reason="docker or podman is not installed")
@pytest.mark.skipif(shutil.which("uv") is None, reason="uv is needed to build the wheel for the image")
def test_the_generated_dockerfile_builds_an_image(tmp_path):
    context = tmp_path / "context"
    wheels = context / "wheels"
    wheels.mkdir(parents=True)
    # The wheel must match the image's Python, so build it with this interpreter.
    subprocess.run(["uv", "build", "--wheel", "--python", sys.executable, "--out-dir", str(wheels)],
                   cwd=ROOT, check=True, timeout=600)
    # vector2api needs uvloop on Linux. Copy the installed one, so no download is needed.
    from vector2.cli.venv import _pack_installed

    assert _pack_installed("uvloop", wheels) is not None
    (context / "Dockerfile").write_text(DOCKERFILE.replace("NAME", "shop"), encoding="utf-8")
    (context / ".dockerignore").write_text(DOCKERIGNORE, encoding="utf-8")
    tag = "vector2-test-shop"
    try:
        built = subprocess.run([ENGINE, "build", "-t", tag, str(context)], capture_output=True, text=True,
                               timeout=1200)
        assert built.returncode == 0, built.stderr[-2000:]
    finally:
        subprocess.run([ENGINE, "rmi", "-f", tag], capture_output=True, timeout=120)
