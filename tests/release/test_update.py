"""`vector2 update`, only from real wheels. `V2_WHEELS` has the new version: the engine,
db, sqlite and testing, and uvloop on Linux. The older version is made here from copies
with another version in them. Needs uv; runs on Linux and on Windows."""

import base64
import functools
import hashlib
import http.server
import os
import pathlib
import shutil
import subprocess
import threading
import tomllib
import zipfile

import pytest

from test_new_user import BIN, END, WHEELS, Server, run

pytestmark = pytest.mark.skipif(not WHEELS, reason="V2_WHEELS is not set")
OLD = "0.9.0b1"
MODULES = ("db", "sqlite", "testing")
PORT = 18496
TOML = '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "a.db"\n'
APP = """from vector2 import App, query, unit


@unit(path="/a")
class Hello:
    @query(path="/hello", public=True)
    async def hello(self) -> str:
        return "hello"


app = App(Hello)
"""


def again(wheel, out, old, new, more=None):
    """A copy of the wheel with the version `new`, and the files `more`, in its RECORD too."""
    target, rows = out / wheel.name.replace(f"-{old}-", f"-{new}-", 1), []
    with zipfile.ZipFile(wheel) as source, zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as made:
        for info in source.infolist():
            data, name = source.read(info), info.filename.replace(f"-{old}.", f"-{new}.", 1)
            if name.endswith(".dist-info/RECORD"):
                record = name
                continue
            if name.endswith(".dist-info/METADATA"):
                data = data.replace(old.encode(), new.encode())
            info.filename = name
            made.writestr(info, data)
            rows.append((name, data))
        for name, data in (more or {}).items():
            made.writestr(name, data)
            rows.append((name, data))
        digest = lambda data: base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
        made.writestr(record, "".join(f"{name},sha256={digest(data)},{len(data)}\n" for name, data in rows) + f"{record},,\n")
    return target


@pytest.fixture(scope="module")
def wheels(tmp_path_factory):
    """The folders `old` and `new`, and the version of `new`."""
    top = tmp_path_factory.mktemp("wheels")
    (top / "old").mkdir()
    (top / "new").mkdir()
    found = {wheel.name: wheel for wheel in pathlib.Path(WHEELS).rglob("*.whl")}
    version = next(name.split("-")[1] for name in found if name.startswith("vector2api-"))
    for name, wheel in found.items():
        if name.split("-")[0] in ("vector2api", *(f"vector2api_{one}" for one in MODULES)):
            shutil.copy(wheel, top / "new")
            again(wheel, top / "old", version, OLD)
        elif name.startswith("uvloop"):
            shutil.copy(wheel, top / "old")
    return top, version


def versions(python):
    """Every package of ours, by its name."""
    lines = run("uv", "pip", "list", "-q", "--format", "freeze", "--python", python, cwd=python.parent).splitlines()
    return dict(line.split("==") for line in lines if line.startswith("vector2api"))


@pytest.fixture(params=["uv", "pip"])
def app(request, wheels, tmp_path):
    """An app with the old version. For pip, uv cannot be found."""
    top, _ = wheels
    run("uv", "venv", "-q", *(["--seed"] if request.param == "pip" else []), "--python", "3.15", "env", cwd=tmp_path)
    python = tmp_path / "env" / BIN / f"python{END}"
    run("uv", "pip", "install", "-q", "--offline", "--no-index", "--find-links", top / "old", "--python", python, f"vector2api=={OLD}", cwd=tmp_path)
    shop = tmp_path / "a shop"
    shop.mkdir()
    (shop / "app.py").write_text(APP, "utf-8")
    (shop / "vector.toml").write_text(TOML, "utf-8")
    (shop / "pyproject.toml").write_bytes(
        f'[project]\r\nname = "shop"\r\ndependencies = [\r\n    "vector2api=={OLD}", # the engine\r\n]\r\n\r\n'
        f'[dependency-groups]\r\ndev = ["vector2api-testing=={OLD}", "pytest"]\r\n'.encode()
    )
    run("uv", "pip", "install", "-q", "--offline", "--no-index", "--find-links", top / "old", "--python", python, *(f"vector2api-{one}=={OLD}" for one in MODULES), cwd=tmp_path)
    env = dict(os.environ)
    if request.param == "pip":
        env["PATH"] = os.pathsep.join(one for one in env["PATH"].split(os.pathsep) if not any(pathlib.Path(one, f"uv{end}").exists() for end in ("", ".exe")))
    vector2 = tmp_path / "env" / BIN / f"vector2{END}"
    return shop, python, vector2, env


def is_new(app, version):
    shop, python, vector2, env = app
    assert versions(python) == {"vector2api": version, **{f"vector2api-{one}": version for one in MODULES}}
    text = (shop / "pyproject.toml").read_bytes()
    assert OLD.encode() not in text and b"# the engine\r\n" in text and text.count(b"\n") == text.count(b"\r\n"), text
    done = subprocess.run([str(vector2), "check"], cwd=shop, capture_output=True, text=True, env=env, timeout=240)
    assert done.returncode == 0 and "vector2 update" not in done.stdout + done.stderr, done
    return tomllib.loads(text.decode())


def test_an_old_app_is_updated_and_answers(app, wheels):
    shop, _, vector2, env = app
    top, version = wheels
    said = run(vector2, "update", "--from", top / "new", cwd=shop, env=env)
    assert f"engine {OLD} -> {version}" in said and f"sqlite {OLD} -> {version}" in said and "vector2 migrate" in said, said
    project = is_new(app, version)
    assert project["dependency-groups"]["dev"] == [f"vector2api-testing=={version}", "pytest"]
    before = (shop / "pyproject.toml").read_bytes()
    assert "Nothing was changed" in run(vector2, "update", "--from", top / "new", cwd=shop, env=env)
    assert (shop / "pyproject.toml").read_bytes() == before
    server = Server(vector2, 18475, "dev", cwd=shop)
    try:
        assert server.get("/a/hello") == (200, b'"hello"')
    finally:
        server.end()
    refused = subprocess.run([str(vector2), "update", OLD, "--from", str(top / "old")], cwd=shop, capture_output=True, text=True, env=env)
    assert refused.returncode == 1 and "older than the engine" in refused.stderr, refused


def test_an_engine_updated_by_hand_is_told_and_repaired(app, wheels):
    shop, python, vector2, env = app
    top, version = wheels
    run("uv", "pip", "install", "-q", "--offline", "--no-index", "--find-links", top / "new", "--python", python, f"vector2api=={version}", cwd=shop)
    done = subprocess.run([str(vector2), "check"], cwd=shop, capture_output=True, text=True, env=env, timeout=240)
    line = f"warning: sqlite is {OLD}, the engine is {version}. Run: vector2 update"
    assert line in (done.stdout + done.stderr).splitlines(), done
    again = subprocess.run([str(vector2), "install", "sqlite", "--from", str(top / "new")], cwd=shop, capture_output=True, text=True, env=env)
    assert again.returncode == 1 and "Run: vector2 update" in again.stderr, again
    run(vector2, "update", "--from", top / "new", cwd=shop, env=env)
    is_new(app, version)


def test_modules_that_fail_are_told_and_the_command_can_run_again(app, wheels, tmp_path):
    shop, python, vector2, env = app
    top, version = wheels
    half = tmp_path / "half"
    shutil.copytree(top / "new", half, ignore=shutil.ignore_patterns("vector2api_sqlite-*"))
    before = (shop / "pyproject.toml").read_bytes()
    done = subprocess.run([str(vector2), "update", "--from", str(half)], cwd=shop, capture_output=True, text=True, env=env, timeout=240)
    assert done.returncode == 1 and f"The engine is {version}. No module was changed" in done.stderr, done
    assert "sqlite" in done.stderr and "vector2 update --from" in done.stderr and "othing was changed" not in done.stderr, done
    assert versions(python)["vector2api-db"] == OLD and (shop / "pyproject.toml").read_bytes() == before
    run(vector2, "update", "--from", top / "new", cwd=shop, env=env)
    is_new(app, version)


@pytest.fixture(scope="module")
def index(wheels, tmp_path_factory):
    """An index as PyPI with engines of a release, old and new, and their modules by address."""
    top, version = wheels
    web = tmp_path_factory.mktemp("web")
    files = web / "simple" / "vector2api"
    files.mkdir(parents=True)
    for folder, one in ((top / "old", OLD), (top / "new", version)):
        place = web / one
        place.mkdir()
        rows = []
        for wheel in sorted(folder.glob("vector2api_*.whl")):
            shutil.copy(wheel, place)
            rows.append(f"{hashlib.sha256(wheel.read_bytes()).hexdigest()}  {wheel.name}\n")
        listed = f"http://127.0.0.1:{PORT}/{one}/\n{''.join(rows)}".encode()
        for wheel in folder.glob("vector2api-*.whl"):
            again(wheel, files, one, one, {"vector2/_modules.txt": listed})
    (files / "index.html").write_text("".join(f'<a href="{one.name}">{one.name}</a>' for one in files.glob("*.whl")), "utf-8")
    asked = []

    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *_):
            asked.append(self.path)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), functools.partial(Quiet, directory=str(web)))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield version, asked
    server.shutdown()


@pytest.mark.parametrize("wanted", [None, "the version"])
def test_a_release_is_updated_from_the_index(app, index, wanted):
    shop, python, vector2, env = app
    version, asked = index
    here = f"http://127.0.0.1:{PORT}/simple/"
    web = {"UV_DEFAULT_INDEX": here, "UV_NO_CACHE": "1", "PIP_INDEX_URL": here, "PIP_NO_CACHE_DIR": "1"}
    env = {**env, **web}
    run("uv", "pip", "install", "-q", "--reinstall-package", "vector2api", "--python", python, f"vector2api=={OLD}", cwd=shop, env={**os.environ, **web})
    asked.clear()
    run(vector2, "update", *([version] if wanted else []), cwd=shop, env=env)
    project = is_new((shop, python, vector2, env), version)
    lines = [line for line in project["dependency-groups"]["dev"] if line.startswith("vector2api")]
    assert lines and all(f"/{version}/" in line and "#sha256=" in line for line in lines), project
    # The names of the modules are not ours on the index: nobody asked for one.
    assert not [path for path in asked if "/simple/vector2api-" in path or "/simple/vector2api_" in path], asked
