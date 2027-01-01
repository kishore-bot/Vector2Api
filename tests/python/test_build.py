"""`vector2 build`: a package of a small app, unpacked where nothing else is and started
with an empty PATH. Needs uv, a network (Python is fetched) and wheels in V2_WHEELS:
vector2api, db, sqlite, pulse and build."""

import hashlib
import http.client
import json
import os
import shutil
import ssl
import subprocess
import sys
import tarfile
import time
from pathlib import Path

import pytest

WHEELS = os.environ.get("V2_WHEELS")
pytestmark = [
    pytest.mark.skipif(sys.platform != "linux", reason="the package of this test is for Linux"),
    pytest.mark.skipif(not WHEELS or not shutil.which("uv"), reason="needs uv and V2_WHEELS"),
]
KEY = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSj\n-----END PRIVATE KEY-----\n"

APP = '''
"""A small shop."""
from dataclasses import dataclass

from vector2 import App, command, query, unit
from vector2.db import Model, add, db, find, key


class Item(Model, table="item"):
    id: int = key()
    name: str


@dataclass
class New:
    name: str


@unit(path="/shop")
class Shop:
    @db
    def put(self, new: New) -> None:
        add(Item(name=new.name))

    @db
    def rows(self) -> list[Item]:
        return find(Item, order=Item.id)

    @command(path="/items", public=True)
    async def make(self, new: New) -> str:
        await self.put(new)
        return new.name

    @query(path="/items", public=True)
    async def every(self) -> list[Item]:
        """Every item."""
        return await self.rows()


app = App(Shop)
'''

TOML = """
[server]
http_tcp = true
[db]
kind = "sqlite"
name = "shop.db"
[pulse]
enabled = true
health = true
[build]
leave_out = ["drafts"]
[flavors.dev.pulse]
sample_every = 1
[flavors.release.server]
cert = "{top}/server/server.pem"
key = "{top}/server/server.key"
[flavors.release.db]
name = "{top}/server/shop.db"
"""


# uv would take a wheel of the same version from its cache, though it was made again.
FRESH = {**os.environ, "UV_NO_CACHE": "1"}


def run(*words, cwd, code=0, env=FRESH, out=False, given=None):
    done = subprocess.run([str(word) for word in words], cwd=cwd, capture_output=True, text=True, timeout=400, env=env, input=given)
    assert done.returncode == code, f"{words}\n{done.stdout[-3000:]}\n{done.stderr[-3000:]}"
    return done.stdout if out or code == 0 else done.stderr


@pytest.fixture(scope="module")
def top(tmp_path_factory):
    return tmp_path_factory.mktemp("build")


@pytest.fixture(scope="module")
def vector2(top):
    """The command in an environment of its own, with the engine from the wheels."""
    run("uv", "venv", "-q", "--python", "3.15", "env", cwd=top)
    python = top / "env/bin/python"
    run("uv", "pip", "install", "-q", "--offline", "--no-index", "--find-links", WHEELS, "--python", python, "vector2api", cwd=top)
    return top / "env/bin/vector2"


@pytest.fixture(scope="module")
def shop(top, vector2):
    folder = top / "a shop"
    for name in ("certs", "drafts", "tests", "wheels"):
        (folder / name).mkdir(parents=True)
    version = run(vector2, "--version", cwd=top).split()[-1]
    texts = {
        "app.py": APP,
        "vector.toml": TOML.format(top=top),
        "pyproject.toml": f'[project]\nname = "shop"\nversion = "1.4.0"\ndependencies = ["vector2api=={version}"]\n',
        ".env": "PASSWORD=x",
        "certs/server.key": KEY,
        "readme.txt": KEY,
        "drafts/a.txt": "x",
        "tests/test_shop.py": "",
    }
    for name, text in texts.items():
        (folder / name).write_text(text)
    for wheel in Path(WHEELS).glob("*.whl"):
        shutil.copy(wheel, folder / "wheels")
    run(vector2, "install", "sqlite", "pulse", "build", "--from", folder / "wheels", cwd=folder)
    run(vector2, "migrate", cwd=folder)
    (top / "server").mkdir()
    openssl = "req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=localhost -keyout server.key -out server.pem"
    run("openssl", *openssl.split(), cwd=top / "server")
    return folder


@pytest.fixture(scope="module")
def built(shop, vector2):
    return json.loads(run(vector2, "build", "--json", cwd=shop))


@pytest.fixture(scope="module")
def unpacked(top, shop, built):
    with tarfile.open(shop / built["file"]) as package:
        package.extractall(top / "opt", filter="data")
    return top / "opt/shop-1.4.0"


def test_the_package_was_started_and_says_what_is_in_it(shop, built):
    assert built["file"] == "dist/shop-1.4.0-release-linux-x86_64.tar.gz"
    assert built["trial"]["started"] and built["trial"]["ready_ms"] > 0 and built["trial"]["memory_mb"] > 5
    assert built["sha256"] == hashlib.sha256((shop / built["file"]).read_bytes()).hexdigest()
    assert built["modules"] == ["db", "pulse", "sqlite"]
    assert {"readme.txt", ".env", "certs", "shop.db"} <= set(built["left_out"]["secret"])
    # Nothing but the package was written, and no part of it stayed behind.
    assert os.listdir(shop / "dist") == [Path(built["file"]).name]


def test_no_key_no_test_and_no_path_of_this_computer_is_inside(top, shop, built, unpacked):
    names = [str(path.relative_to(unpacked)) for path in unpacked.rglob("*")]
    inside = {name.removeprefix("app/") for name in names if name.startswith("app/")}
    assert {"app.py", "vector.toml", "pyproject.toml"} <= inside
    for name in (".env", "certs", "readme.txt", "shop.db", "drafts", "tests", "wheels", "dist"):
        assert name not in inside
    # An empty folder: the service puts its data there.
    assert os.listdir(unpacked / "app/.vector") == []
    assert not [name for name in names if name.endswith((".pyi", "/v2-build", ".key", ".pem")) or "/pip" in name or "/tkinter" in name]
    # The start asks for each name of [modules] use, so the tool is known without its program.
    assert any(name.endswith("vector2/build/module.toml") for name in names)
    # The paths of the server are in vector.toml, which the test wrote with its own folder.
    for path in unpacked.rglob("*"):
        if path.is_file() and not path.is_symlink() and path != unpacked / "app/vector.toml":
            data = path.read_bytes()
            assert str(shop).encode() not in data and b"vector2-build-" not in data and b"BEGIN PRIVATE KEY-----\nMII" not in data, path
    about = json.loads((unpacked / "about.json").read_text())
    for name, known in about["files"].items():
        if isinstance(known, str):
            assert hashlib.sha256((unpacked / name).read_bytes()).hexdigest() == known, name


def test_the_same_input_gives_the_same_bytes(shop, vector2, built):
    again = json.loads(run(vector2, "build", "release", "--out", "other", "--json", cwd=shop))
    assert again["sha256"] == built["sha256"]
    shutil.rmtree(shop / "other")


def ask(port, method, path, body=None):
    context = ssl._create_unverified_context()
    conn = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=10)
    try:
        conn.request(method, path, body, {"content-type": "application/json"} if body else {})
        reply = conn.getresponse()
        return reply.status, reply.read().decode()
    finally:
        conn.close()


@pytest.mark.parametrize("workers", [1, 2])
def test_it_runs_elsewhere_with_an_empty_path(top, unpacked, built, workers):
    """Workers start the Python of the package again, so both ways are asked."""
    config = unpacked / "app/vector.toml"
    text = config.read_text()
    config.write_text(text.replace("[server]\n", f"[server]\nworkers = {workers}\n", 1))
    program, env = unpacked / "bin/shop", {"PATH": ""}
    run(program, "migrate", "--flavor", "release", cwd="/", env=env)
    log = top / f"run-{workers}.log"
    with log.open("wb") as out:
        server = subprocess.Popen([program, "run", "--port", "18611"], cwd="/", env=env, stdout=out, stderr=out)
    try:
        end = time.monotonic() + 30
        while "listening on" not in log.read_text():
            assert server.poll() is None and time.monotonic() < end, log.read_text()
            time.sleep(0.05)
        assert ask(18611, "GET", "/healthz")[0] == 200
        assert ask(18611, "POST", "/shop/items", json.dumps({"name": f"milk {workers}"}))[0] in (200, 201)
        status, body = ask(18611, "GET", "/shop/items")
        assert status == 200 and json.loads(body)[-1]["name"] == f"milk {workers}"
        server.terminate()
        assert server.wait(30) == 0, log.read_text()
    finally:
        server.kill()
        config.write_text(text)


def test_what_cannot_work_on_a_server_is_refused_before_anything_is_fetched(shop, vector2):
    config = shop / "vector.toml"
    text = config.read_text()
    for old, new, says in [
        (f'key = "{shop.parent}/server/server.key"', 'key = "certs/server.key"', "keys and certificates never go in"),
        (f'name = "{shop.parent}/server/shop.db"', 'name = "data/shop.db"', "would be lost with the next version"),
        ('leave_out = ["drafts"]', 'image = true', "image, which is unknown"),
    ]:
        assert old in text
        config.write_text(text.replace(old, new))
        try:
            assert says in run(vector2, "build", cwd=shop, code=1)
        finally:
            config.write_text(text)
    assert "no wheels of vector2api for linux-aarch64 yet" in run(vector2, "build", "--platform", "linux-aarch64", cwd=shop, code=1)
    assert "release, uat or dev" in run(vector2, "build", "prod", cwd=shop, code=1)
    assert "needs uv" in run(vector2, "build", cwd=shop, code=1, env={**FRESH, "PATH": "/nowhere"})


def test_an_app_that_does_not_start_here_is_said_and_never_called_started(shop, vector2):
    source = (shop / "app.py").read_text()
    (shop / "app.py").write_text(
        source.replace("import App,", "import on_start, App,").replace(
            "class Shop:\n", 'class Shop:\n    @on_start\n    async def server_only(self) -> None:\n        raise RuntimeError("only there")\n\n'
        )
    )
    try:
        said = run(vector2, "build", "--out", "other", cwd=shop, code=2, out=True)
    finally:
        (shop / "app.py").write_text(source)
        shutil.rmtree(shop / "other", ignore_errors=True)
    assert "NOT STARTED it was started here and ended at its start" in said and "only there" in said and "ready in" not in said


def test_dev_keeps_everything_and_starts(shop, vector2):
    made = json.loads(run(vector2, "build", "dev", "--json", cwd=shop))
    assert made["trial"]["started"] and made["left_out"]["spare"] == []
    with tarfile.open(shop / made["file"]) as package:
        names = package.getnames()
    assert any(name.endswith("python/bin/v2-build") for name in names)
    assert "shop-1.4.0/app/tests/test_shop.py" in names and "shop-1.4.0/app/.env" not in names
    assert "shop-1.4.0/shop.service" not in names and any("/_engine.pyi" in name for name in names)


SECRET = '''
from vector2 import App, Secret, query, settings, unit


@settings("shop")
class Settings:
    name: str
    token: Secret


@unit(path="/shop")
class Shop:
    config: Settings

    @query(path="/name", public=True)
    async def name(self) -> str:
        return self.config.name


app = App(Shop)
'''


def test_only_the_flavor_of_the_package_goes_in(top, shop, vector2):
    """The server has the key of release alone, and `check` judges every flavor that a file names."""
    folder = top / "secret"
    folder.mkdir()
    shutil.copytree(shop / "wheels", folder / "wheels")
    (folder / "app.py").write_text(SECRET)
    (folder / "pyproject.toml").write_text((shop / "pyproject.toml").read_text().replace('"shop"', '"secret"'))
    server = f'[flavors.release.server]\ncert = "{top}/server/server.pem"\nkey = "{top}/server/server.key"\n'
    (folder / "vector.toml").write_text('[modules]\nuse = ["db", "sqlite", "pulse", "build"]\n[shop]\nname = "a"\n[flavors.dev.pulse]\nenabled = true\n' + server)
    for flavor in ("dev", "release"):
        run(vector2, "secrets", "init", "--flavor", flavor, cwd=folder)
        run(vector2, "secrets", "set", "shop.token", "--flavor", flavor, cwd=folder, given=f"a long secret 0123456789 of {flavor}")
    made = json.loads(run(vector2, "build", "--json", cwd=folder))
    assert not made["trial"]["started"] and "secrets of release" in made["trial"]["why"]
    with tarfile.open(folder / made["file"]) as package:
        package.extractall(top / "opt", filter="data")
    at = top / "opt/secret-1.4.0"
    for name in ("vector.toml", "secrets.toml"):
        text = (at / "app" / name).read_text()
        assert "release" in text and "dev" not in text, text
    env = {"PATH": "", "VECTOR_KEY_FILE": str(folder / ".vector/keys/release.key")}
    run(at / "bin/secret", "check", cwd="/", env=env)
