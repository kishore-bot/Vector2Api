"""Runs the example of docs/jobs.md as a reader does: its vector.toml, `vector2
migrate`, its app and its test. Needs the modules `sqlite`, `jobs` and `testing`."""

import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest

pytest.importorskip("vector2.jobs")
pytest.importorskip("vector2.testing")

PAGE = (Path(__file__).resolve().parents[2] / "docs" / "jobs.md").read_text(encoding="utf-8")


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def ran(folder: Path, *words: str) -> str:
    done = subprocess.run([sys.executable, *words], cwd=folder, capture_output=True, text=True, timeout=60,
                          env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (words, done.stdout, done.stderr)
    return done.stdout + done.stderr


def test_the_example_and_its_test_work_as_written(tmp_path):
    config = blocks("toml")[0]
    assert tomllib.loads(config)["modules"]["use"] == ["db", "sqlite", "jobs"]
    # What the page says about a test: the module `testing`, and a database for tests.
    config = config.replace('"jobs"]', '"jobs", "testing"]').replace("shop.db", "shop_test.db")
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    app, test = blocks("python")
    (tmp_path / "app.py").write_text(app, encoding="utf-8")
    (tmp_path / "test_app.py").write_text(test, encoding="utf-8")
    ran(tmp_path, "-m", "vector2", "migrate")
    out = ran(tmp_path, "-c", "import asyncio, test_app; asyncio.run(test_app.test_receipt(), loop_factory=asyncio.SelectorEventLoop)")
    assert out.startswith("receipt 7 False "), out
    assert "no jobs" in ran(tmp_path, "-m", "vector2", "jobs", "list")
    assert "no jobs" in ran(tmp_path, "-m", "vector2", "jobs", "dead")


def test_the_settings_of_the_page_are_those_of_the_module():
    settings = tomllib.loads(next(one for one in blocks("toml") if "max_waiting" in one))["jobs"]
    wanted = {"database", "workers", "poll", "lease", "retry_base", "retry_max", "keep", "keep_dead", "max_input",
              "max_waiting"}
    assert set(settings) == wanted
