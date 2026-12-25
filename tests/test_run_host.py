"""`vector run` chooses its host: vector2-server for an app that needs no Python, on Linux,
else the Python host, with the reasons."""

import asyncio
import json
import os
import signal
import stat
import sys
from pathlib import Path

import pytest
from test_native_server import fetch, server_binary  # noqa: F401 (fixture)

from vector2 import App, Model, key, on_start, query, unit
from vector2.cli import host
from vector2.cli.host import NATIVE, NOT_INSTALLED, PYTHON, choose, find_binary
from vector2.api.load import load_app
from vector2.cli.main import main
from vector2.cli.native_build import MANIFEST
from vector2.config.settings import Config
from vector2.config.vault import Vault
from vector2.data.db import open_db

LINUX = sys.platform.startswith("linux")
VECTOR = str(Path(sys.executable).with_name("vector"))
DATABASE = {"database": {"name": "shop", "user": "app"}}
BINARY = "/opt/vector2-server"


class HostNote(Model):
    id: int = key()
    text: str


@unit
class Pages:
    recent = query(HostNote, path="/", public=True).newest().page(5)


@unit
class Mixed:
    recent = query(HostNote, path="/", public=True).newest().page(5)

    @query(public=True)
    async def count(self) -> int:
        return 1


@unit
class Started:
    recent = query(HostNote, path="/", public=True).newest().page(5)

    @on_start
    async def warm(self) -> None:
        pass


class Client:
    """Made by a provider function."""


async def client() -> Client:
    return Client()


def pick(app, binary=BINARY, **options):
    return choose(app, "app.py", binary, platform="linux", **options)


def test_an_app_without_python_goes_to_vector2_server():
    host_name, reasons, manifest = pick(App(Pages, config=DATABASE))
    assert (host_name, reasons) == (NATIVE, [])
    assert manifest["missing"] == [] and manifest["routes"][0]["page"] is not None


@pytest.mark.parametrize(("app", "found"), [
    # A route with a Python handler.
    (lambda: App(Mixed, config=DATABASE), "GET /mixed/count (Mixed.count): it runs a Python handler"),
    # The manifest lists it as missing.
    (lambda: App(Started, config=DATABASE), "start and stop hooks: Started.warm run in Python"),
    (lambda: App(Pages, config=DATABASE | {"server": {"websocket_origins": ["https://a.example"]}}),
     "[server] websocket_origins: "),
    # Only warnings in the manifest, but the Python host does them.
    (lambda: App(Pages, config=DATABASE | {"server": {"workers": 2}}), "[server] workers = 2"),
    (lambda: App(Pages, config=DATABASE | {"pulse": {"enabled": True}}), "[pulse] is on"),
    (lambda: App(Pages, config={"database": DATABASE["database"] | {"replicas": ["127.0.0.1:5433"]}}),
     "[database] replicas"),
    # Opened at start by the Python host, unknown to vector2-server.
    (lambda: App(Pages, config=DATABASE, provide=[client]), "client starts in Python"),
    # build_manifest refuses it.
    (lambda: App(Pages, config={"database": {"name": "shop.db", "kind": "sqlite"}}),
     'cannot serve it: Pages need PostgreSQL, not kind = "sqlite".'),
])
def test_the_python_host_serves_with_a_reason(app, found):
    host_name, reasons, _ = pick(app())
    assert host_name == PYTHON
    assert any(found in reason for reason in reasons), reasons


def test_reasons_without_a_switch_at_all():
    app = App(Pages, config=DATABASE)
    assert choose(app, "app.py", BINARY, platform="win32") == (PYTHON, ["vector2-server runs on Linux only"], None)
    assert choose(app, "app.py", BINARY, platform="darwin").host == PYTHON
    off = App(Pages, config=DATABASE | {"server": {"native": False}})
    assert pick(off) == (PYTHON, ["[server] native = false"], None)
    host_name, reasons, manifest = pick(app, binary=None)
    assert (host_name, reasons) == (PYTHON, [NOT_INSTALLED]) and manifest is not None
    assert pick(app, binary=None, binary_problem="too old").reasons == ["too old"]


def test_only_the_first_parts_are_listed(monkeypatch):
    lines = [f"part {i}" for i in range(5)]
    monkeypatch.setattr(host, "not_native", lambda manifest: lines)
    assert pick(App(Pages, config=DATABASE)).reasons == [
        "part 0", "part 1", "part 2", "and 2 more (vector build --native lists them)"]


def test_an_export_that_fails_keeps_the_python_host(monkeypatch):
    def broken(app, target):
        raise TypeError("a Thing cannot be encoded")

    monkeypatch.setattr(host, "build_manifest", broken)
    assert pick(App(Pages, config=DATABASE)) == (
        PYTHON, ["vector2-server cannot serve it: TypeError: a Thing cannot be encoded"], None)


def _executable(path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\n")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return path


@pytest.mark.skipif(os.name == "nt", reason="looks for vector2-server.exe and needs no X bit")
def test_where_the_binary_is_found(tmp_path, monkeypatch):
    python = tmp_path / "venv" / "bin" / "python"
    on_path = _executable(tmp_path / "path" / "vector2-server")
    given = _executable(tmp_path / "given" / "vector2-server")
    monkeypatch.setenv("PATH", str(tmp_path / "empty"))
    assert find_binary(str(python), {}) == (None, NOT_INSTALLED)
    assert find_binary(str(python), {"VECTOR2_SERVER_BIN": str(given)}) == (str(given), "")
    monkeypatch.setenv("PATH", str(on_path.parent))
    assert find_binary(str(python), {"VECTOR2_SERVER_BIN": str(given)}) == (str(on_path), "")
    beside = _executable(python.with_name("vector2-server"))
    assert find_binary(str(python), {}) == (str(beside), "")
    # Not runnable: skipped.
    beside.chmod(0o644)
    assert find_binary(str(python), {}) == (str(on_path), "")


@pytest.mark.skipif(os.name == "nt", reason="needs the X bit")
def test_the_installed_package_must_match(tmp_path, monkeypatch):
    python = tmp_path / "bin" / "python"
    _executable(python.with_name("vector2-server"))
    versions = {"vector2-server": "0.2.0", "vector2api": "0.1.0"}
    monkeypatch.setattr(host.metadata, "version", versions.__getitem__)
    assert find_binary(str(python), {}) == (None, "vector2-server 0.2.0 is not the version of vector2api 0.1.0")
    versions["vector2-server"] = "0.1.0"
    assert find_binary(str(python), {})[0] == str(python.with_name("vector2-server"))


APP = '''
from vector2 import App, Model, key, query, unit


class Note(Model):
    id: int = key()
    text: str


@unit
class Notes:
    recent = query(Note, path="/", public=True).newest().page(5)
EXTRA

app = App(Notes)
'''

PYTHON_ROUTE = '''
    @query(public=True)
    async def count(self) -> int:
        return 1
'''


def project(folder: Path, tls, database: dict | None = None, extra: str = "") -> Path:
    """A dev app in a folder of its own, with the database password in the vault."""
    folder.mkdir(parents=True, exist_ok=True)
    database = database or {"name": "shop", "user": "app", "port": 5432}
    lines = ["[server]", "port = 0", f"cert = {json.dumps(tls.cert)}", f"key = {json.dumps(tls.key)}",
             "[database]"] + [f"{name} = {json.dumps(database[name])}" for name in ("name", "user", "port")]
    (folder / "vector.toml").write_text("\n".join(lines) + "\n", encoding="utf-8")
    if "password" in database:
        vault = Vault(folder, "dev")
        vault.init()
        vault.set("database.password", database["password"])
    (folder / "app.py").write_text(APP.replace("EXTRA", extra), encoding="utf-8")
    return folder / "app.py"


class Exec(BaseException):
    """Not an Exception: `vector run` must not catch it."""


@pytest.mark.skipif(not LINUX, reason="vector2-server is for Linux")
def test_run_writes_the_manifest_and_becomes_vector2_server(tmp_path, tls, monkeypatch, capsys):
    app_py = project(tmp_path, tls)
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.setattr(host, "find_binary", lambda: (BINARY, ""))

    def execv(path, argv):
        raise Exec(path, argv)

    monkeypatch.setattr(host.os, "execv", execv)
    with pytest.raises(Exec) as started:
        main(["run", str(app_py), "--flavor", "dev", "--port", "9443"])
    folder = os.path.abspath(tmp_path)
    assert started.value.args == (BINARY, [
        BINARY, os.path.join(folder, str(MANIFEST)), "--folder", folder, "--host", "127.0.0.1",
        "--port", "9443", "--cert", tls.cert, "--key", tls.key])
    data = json.loads((tmp_path / MANIFEST).read_bytes().split(b"\n", 1)[1])
    assert data["flavor"] == "dev" and data["routes"][0]["name"] == "Notes.recent"
    assert capsys.readouterr().err == f"vector run: vector2-server serves {app_py}, with no Python in the process\n"

    # A binary that cannot start: the Python host serves.
    def failing(path, argv):
        raise PermissionError(13, "Permission denied")

    served = []
    monkeypatch.setattr(host.os, "execv", failing)
    monkeypatch.setattr(App, "run", lambda self, *args, **options: served.append(args))
    assert main(["run", str(app_py), "--flavor", "dev"]) == 0
    assert served == [("127.0.0.1", 0)]
    assert "vector2-server cannot start: [Errno 13] Permission denied" in capsys.readouterr().err

    # A manifest that cannot be written or rendered: the Python host serves as well.
    def unwritable(manifest, destination):
        raise ValueError("Out of range float values are not JSON compliant")

    monkeypatch.setattr(host, "write_manifest", unwritable)
    assert main(["run", str(app_py), "--flavor", "dev"]) == 0
    assert len(served) == 2
    assert "cannot start: ValueError: Out of range" in capsys.readouterr().err


@pytest.mark.skipif(not LINUX, reason="vector2-server is for Linux")
async def test_vector_run_starts_vector2_server(server_binary, database, tls, tmp_path) -> None:  # noqa: F811
    app_py = project(tmp_path, tls, database)
    load_app(str(app_py))
    import app as module

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(module.Note)
        for text in ("one", "two"):
            await db.add(module.Note(text=text))
    process = await asyncio.create_subprocess_exec(
        VECTOR, "run", str(app_py), "--flavor", "dev", cwd=tmp_path,
        env=os.environ | {"VECTOR2_SERVER_BIN": server_binary},
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        line = await asyncio.wait_for(process.stdout.readline(), 120)
        said = await asyncio.wait_for(process.stderr.readline(), 10)
        assert said.decode().startswith("vector run: vector2-server serves"), said
        assert line.startswith(b"ready "), (line, said)
        # The same process, now vector2-server, with no Python in it.
        assert Path(os.readlink(f"/proc/{process.pid}/exe")).name == "vector2-server"
        maps = Path(f"/proc/{process.pid}/maps").read_text()
        assert "libpython" not in maps and "_native" not in maps
        status, _, body = await fetch(tls, int(line.split()[1]), "/notes")
        assert status == 200, body
        assert [row["text"] for row in json.loads(body)["rows"]] == ["two", "one"]
        process.send_signal(signal.SIGTERM)
        assert await asyncio.wait_for(process.wait(), 20) == 0
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()


@pytest.mark.skipif(not LINUX, reason="vector2-server is for Linux")
async def test_vector_run_keeps_a_mixed_app_in_python(server_binary, database, tls, tmp_path) -> None:  # noqa: F811
    app_py = project(tmp_path, tls, database, extra=PYTHON_ROUTE)
    process = await asyncio.create_subprocess_exec(
        VECTOR, "run", str(app_py), "--flavor", "dev", cwd=tmp_path,
        env=os.environ | {"VECTOR2_SERVER_BIN": server_binary},
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        said = (await asyncio.wait_for(process.stderr.readline(), 60)).decode()
        assert said == (f"vector run: the Python host serves {app_py} "
                        "(GET /notes/count (Notes.count): it runs a Python handler)\n"), said
        line = await asyncio.wait_for(process.stdout.readline(), 60)
        assert line.startswith(b"listening on https://"), line
        assert "_native" in Path(f"/proc/{process.pid}/maps").read_text()
        process.send_signal(signal.SIGTERM)
        assert await asyncio.wait_for(process.wait(), 20) == 0
    finally:
        if process.returncode is None:
            process.kill()
            await process.wait()


def test_the_server_wheel_has_the_version_of_vector2api():
    import tomllib

    root = Path(__file__).resolve().parents[1]
    ours = tomllib.loads((root / "pyproject.toml").read_text(encoding="utf-8"))
    server = tomllib.loads((root / "crates" / "v2-server" / "pyproject.toml").read_text(encoding="utf-8"))
    version = ours["project"]["version"]
    assert server["project"]["name"] == "vector2-server" and server["project"]["version"] == version
    assert server["tool"]["maturin"]["bindings"] == "bin"
    assert ours["project"]["optional-dependencies"]["native"] == [f"vector2-server=={version}; sys_platform == 'linux'"]
    # Built from this repository: uv must not resolve it.
    assert ours["tool"]["uv"]["exclude-dependencies"] == ["vector2-server"]
