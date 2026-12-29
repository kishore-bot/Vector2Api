"""`vector2 test --fuzz` on a small app with one route for each kind of finding.
Needs Linux, `unshare` and the module `testing` installed (tests/fixtures.sh)."""

import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="fuzz closes the network with unshare")

APP = '''
import socket
import time

from vector2 import App, Caller, query, unit


@unit(path="/")
class Routes:
    @query(path="/right", allow="things:read")
    async def right(self, count: int = 1) -> int:
        return count % 7

    @query(path="/boom", public=True)
    async def boom(self) -> str:
        raise RuntimeError("broken")

    @query(path="/slow", public=True)
    async def slow(self) -> str:
        time.sleep(1000)
        return "late"

    @query(path="/wrong", public=True)
    async def wrong(self) -> int:
        return "text"

    @query(path="/out", public=True)
    async def out(self) -> str:
        try:
            socket.create_connection(("192.0.2.1", 80), timeout=2).close()
        except OSError:
            return "closed"
        raise RuntimeError("the network is open")


app = App(Routes, tokens={"none": Caller("test")})
'''


def fuzz(folder: Path, *words: str, settings: str = '[modules]\nuse = ["testing"]\n'):
    (folder / "vector.toml").write_text(settings, encoding="utf-8")
    (folder / "app.py").write_text(APP, encoding="utf-8")
    program = Path(sys.executable).parent / "v2-test"
    return subprocess.run(
        [program, "--fuzz", "--cases", "3", *words], cwd=folder, capture_output=True, text=True, timeout=300
    )


def test_each_broken_route_is_found_and_the_right_ones_are_not(tmp_path):
    done = fuzz(tmp_path)
    assert done.returncode == 1, done.stdout + done.stderr
    assert "GET /boom" in done.stdout and "server error" in done.stdout
    assert "GET /slow" in done.stdout and "no answer in time" in done.stdout
    assert "GET /wrong" in done.stdout and "does not fit its type" in done.stdout
    assert "GET /right" not in done.stdout and "GET /out" not in done.stdout


def test_a_right_route_ends_with_0(tmp_path):
    done = fuzz(tmp_path, "--route", "GET /right")
    assert done.returncode == 0, done.stdout + done.stderr


def test_a_database_that_is_there_is_refused_and_kept(tmp_path):
    (tmp_path / "app_test.db").write_bytes(b"real data")
    settings = '[modules]\nuse = ["db", "sqlite", "testing"]\n[db]\nkind = "sqlite"\nname = "app_test.db"\n'
    done = fuzz(tmp_path, settings=settings)
    assert done.returncode == 2 and "there already" in done.stderr, done.stdout + done.stderr
    assert (tmp_path / "app_test.db").read_bytes() == b"real data"


FORMS = '''
from dataclasses import dataclass
from typing import Annotated

from vector2 import App, Form, MaxLen, Types, Upload, command, unit


@dataclass
class NewPhoto:
    title: Annotated[str, MaxLen(20)]
    photo: Annotated[Upload, Types("image/png")]
    count: int = 1


@unit(path="/")
class Routes:
    @command(path="/photo", public=True)
    async def photo(self, new: Annotated[NewPhoto, Form()]) -> str:
        data = await new.photo.read()
        if data.startswith(b"\\x89PNG"):
            raise RuntimeError("a made file reached the method")
        return "ok"


app = App(Routes)
'''


def test_a_form_is_fuzzed_with_values_and_files(tmp_path):
    (tmp_path / "vector.toml").write_text('[modules]\nuse = ["testing"]\n', encoding="utf-8")
    (tmp_path / "app.py").write_text(FORMS, encoding="utf-8")
    program = Path(sys.executable).parent / "v2-test"
    done = subprocess.run(
        [program, "--fuzz", "--cases", "6", "--seed", "7"], cwd=tmp_path, capture_output=True, text=True, timeout=300
    )
    assert done.returncode == 1, done.stdout + done.stderr
    assert "POST /photo" in done.stdout and "server error" in done.stdout, done.stdout
