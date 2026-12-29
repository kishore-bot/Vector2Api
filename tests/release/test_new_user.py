"""What a new user does, only from the wheels in `V2_WHEELS`: an empty environment, a
new app, `check`, `dev`, `run`, requests. Runs on Linux and on Windows. Needs uv,
curl and openssl. The tests run in their order and share one folder."""

import base64
import json
import os
import pathlib
import secrets
import shutil
import signal
import subprocess
import time

import pytest

WHEELS = os.environ.get("V2_WHEELS")
WINDOWS = os.name == "nt"
BIN = "Scripts" if WINDOWS else "bin"
END = ".exe" if WINDOWS else ""
pytestmark = pytest.mark.skipif(not WHEELS, reason="V2_WHEELS is not set")

TOML = """
[server]
http_tcp = true
log = "json"
[modules]
use = ["db", "sqlite", "login", "openapi", "static", "local"]
[db]
kind = "sqlite"
name = "shop.db"
[openapi]
serve = true
[login]
sign_up = true
tenant = "acme"
permissions = ["notes"]
[static]
dir = "public"
path = "/assets"
[storage]
kind = "local"
[flavors.release.server]
cert = "certs/server.pem"
key = "certs/server.key"
"""

APP = '''
from dataclasses import dataclass
from datetime import timedelta
from typing import Annotated

from vector2 import App, CookieSession, Download, Form, MaxSize, Upload, command, query, unit
from vector2.db import Model, add, db, find, key
from vector2.storage import FileRef, Storage


class Item(Model, table="item", unique=[("name",)]):
    id: int = key()
    name: str
    lasts: timedelta


@dataclass
class New:
    name: str
    lasts: timedelta


@dataclass
class Cart:
    names: set[str]


@dataclass
class Note:
    name: str
    file: Annotated[Upload, MaxSize("1 MB")]


@unit(path="/shop", tag="Shop")
class Shop:
    files: Storage

    @db
    def put(self, new: New) -> None:
        add(Item(name=new.name, lasts=new.lasts))

    @db
    def rows(self) -> list[Item]:
        return find(Item, order=Item.id)

    @command(path="/items", public=True)
    async def make(self, new: New, cart: CookieSession[Cart]) -> New:
        await self.put(new)
        now = cart.data or Cart(set())
        cart.save(Cart(now.names | {new.name}))
        return new

    @query(path="/items", public=True)
    async def every(self) -> list[Item]:
        return await self.rows()

    @query(path="/cart", public=True)
    async def mine(self, cart: CookieSession[Cart]) -> Cart:
        return cart.data or Cart(set())

    @command(path="/notes", allow="notes")
    async def note(self, new: Annotated[Note, Form()]) -> str:
        return (await new.file.save(self.files, f"notes/{new.name}")).path

    @query(path="/notes/{name}", allow="notes")
    async def read(self, name: str) -> Download:
        return Download(FileRef(f"notes/{name}"))

    @query(path="/word", public=True)
    async def word(self) -> str:
        return "before"


app = App(Shop)
'''


def run(*words, cwd, **more):
    done = subprocess.run([str(word) for word in words], cwd=cwd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=240, **more)
    assert done.returncode == 0, f"{words}\n{done.stdout[-3000:]}\n{done.stderr[-3000:]}"
    return done.stdout


class Server:
    """`vector2 dev` or `run`. It ends with Ctrl+C on Linux and Ctrl+Break on Windows."""

    def __init__(self, vector2, port, *words, cwd):
        self.port, self.log = port, cwd / f"{words[0]}.log"
        group = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if WINDOWS else {"start_new_session": True}
        with self.log.open("wb") as out:
            self.child = subprocess.Popen([str(vector2), *words, "--port", str(port)], cwd=cwd, stdout=out, stderr=out, **group)
        self.until(lambda: self.get("/nothing")[0] == 404, "the server does not answer")

    def text(self):
        return self.log.read_text("utf-8", "replace")

    def until(self, done, why, seconds=60):
        end = time.monotonic() + seconds
        while not done():
            assert self.child.poll() is None, f"ended with {self.child.returncode}\n{self.text()[-3000:]}"
            assert time.monotonic() < end, f"{why}\n{self.text()[-3000:]}"
            time.sleep(0.2)

    def get(self, path, *more):
        """The status and the body."""
        done = subprocess.run(["curl", "-sk", "--path-as-is", "--max-time", "10", "-w", "\n%{http_code}", *more, f"https://localhost:{self.port}{path}"], capture_output=True)
        body, _, status = done.stdout.rpartition(b"\n")
        return int(status or 0), body

    def end(self):
        if self.child.poll() is None:
            self.child.send_signal(signal.CTRL_BREAK_EVENT if WINDOWS else signal.SIGINT)
        try:
            return self.child.wait(20)
        finally:
            self.child.kill()


@pytest.fixture(scope="module")
def place(tmp_path_factory):
    top = tmp_path_factory.mktemp("user")
    # One folder, as a user has it.
    (top / "wheels").mkdir()
    for wheel in pathlib.Path(WHEELS).rglob("*.whl"):
        shutil.copy(wheel, top / "wheels")
    run("uv", "venv", "-q", "--python", "3.15", "env", cwd=top)
    python = top / "env" / BIN / f"python{END}"
    run("uv", "pip", "install", "-q", "--offline", "--no-index", "--find-links", top / "wheels", "--python", python, "vector2api", cwd=top)
    return top


@pytest.fixture(scope="module")
def vector2(place):
    return place / "env" / BIN / f"vector2{END}"


@pytest.fixture(scope="module")
def shop(place, vector2):
    folder = place / "a shop"  # A space, as in many folders on Windows.
    (folder / "public").mkdir(parents=True)
    (folder / "certs").mkdir()
    (folder / "vector.toml").write_text(TOML, "utf-8")
    (folder / "app.py").write_text(APP, "utf-8")
    (folder / "public" / "a.txt").write_bytes(b"hello from a file")
    (folder / "public" / ".env").write_bytes(b"hidden")
    (folder / "secret.txt").write_bytes(b"outside")
    env = {**os.environ, "MSYS_NO_PATHCONV": "1"}
    run("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2", "-subj", "/CN=localhost",
        "-addext", "subjectAltName=DNS:localhost", "-keyout", "certs/server.key", "-out", "certs/server.pem", cwd=folder, env=env)
    run(vector2, "install", "sqlite", "login", "openapi", "static", "local", "--from", place / "wheels", cwd=folder)
    for flavor in ("dev", "release"):
        run(vector2, "secrets", "init", "--flavor", flavor, cwd=folder)
        run(vector2, "secrets", "set", "session.key", "--flavor", flavor, cwd=folder, input=secrets.token_urlsafe(48))
        made = subprocess.run(["openssl", "genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256", "-outform", "DER"], capture_output=True, check=True)
        run(vector2, "secrets", "set", "login.key", "--flavor", flavor, cwd=folder, input=base64.b64encode(made.stdout).decode())
    return folder


def test_the_program_starts(place, vector2):
    assert "2.0" in run(vector2, "--version", cwd=place)


def test_a_new_app_is_checked_and_served(place, vector2):
    run(vector2, "new", "fresh", "--from", place / "wheels", cwd=place)
    app = place / "fresh"
    own = app / ".venv" / BIN / f"vector2{END}"
    run(own, "check", cwd=app)
    server = Server(own, 18470, "dev", cwd=app)
    server.end()


def test_dev_shows_an_edit(shop, vector2):
    run(vector2, "check", cwd=shop)
    server = Server(vector2, 18471, "dev", cwd=shop)
    try:
        assert server.get("/shop/word") == (200, b'"before"')
        (shop / "app.py").write_text(APP.replace('"before"', '"after"'), "utf-8")
        server.until(lambda: server.get("/shop/word")[1] == b'"after"', "the edit is not served")
    finally:
        server.end()


@pytest.fixture(scope="module")
def release(shop, vector2):
    run(vector2, "check", "--flavor", "release", cwd=shop)
    run(vector2, "migrate", "--flavor", "release", cwd=shop)
    server = Server(vector2, 18472, "run", "--flavor", "release", cwd=shop)
    yield server
    code = server.end()
    assert code == 0, f"{code}\n{server.text()[-2000:]}"


# Over HTTP/2 a browser says with `sec-fetch-site` that the page is of this server.
OWN = ("-H", "origin: https://localhost:18472", "-H", "sec-fetch-site: same-origin")
JSON = ("-H", "content-type: application/json", *OWN)


def test_a_database_answers(release, shop):
    jar = ("-b", str(shop / "jar"), "-c", str(shop / "jar"))
    tea = '{"name":"tea","lasts":"PT1H30M"}'
    assert release.get("/shop/items", *JSON, *jar, "-d", tea) == (200, tea.encode())
    status, body = release.get("/shop/items", *JSON, "-d", tea)
    assert status == 409 and b'"name"' in body
    # The user is told; the log of the app has no error for it.
    assert '"ERROR"' not in release.text(), release.text()[-2000:]
    assert json.loads(release.get("/shop/items")[1])[0]["lasts"] == "PT1H30M"
    assert release.get("/shop/cart", *jar)[1] == b'{"names":["tea"]}'
    foreign = ("-H", "origin: https://evil.example", "-H", "content-type: application/json")
    assert release.get("/shop/items", *foreign, "-d", tea.replace("tea", "x"))[0] == 403


def test_files_stay_inside_their_folder(release):
    assert release.get("/assets/a.txt") == (200, b"hello from a file")
    assert release.get("/assets/a.txt", "-r", "6-9") == (206, b"from")
    for bad in ("/assets/.env", "/assets/ENV~1", "/assets/../secret.txt", "/assets/..%5csecret.txt", "/assets/a.txt::$DATA", "/assets/a.txt.", "/assets/NUL", "/assets/C:/Windows/win.ini"):
        status, body = release.get(bad)
        assert status in (400, 404), (bad, status, body[:80])


def test_an_upload_comes_back(release, shop):
    (shop / "up.bin").write_bytes(bytes(range(256)) * 2000)
    where = str(shop / "up.bin").replace("\\", "/")
    account = '{"username":"ann","password":"correct horse battery"}'
    status, body = release.get("/auth/sign-up", "-H", "content-type: application/json", "-d", account)
    assert status in (200, 201), body
    signed = ("-H", "authorization: Bearer " + json.loads(body)["access_token"])
    assert release.get("/shop/notes/one.bin")[0] == 401
    for _ in range(2):  # The second time it takes the place of a file.
        status, body = release.get("/shop/notes", *signed, "-F", "name=one.bin", "-F", f'file=@"{where}"')
        assert status in (200, 201), (body, release.text()[-3000:])
    status, body = release.get("/shop/notes/one.bin", *signed)
    assert (status, body) == (200, (shop / "up.bin").read_bytes())
    assert release.get("/shop/notes/none.bin", *signed)[0] == 404


def test_the_api_page_and_http2(release):
    assert b"Authorize" in release.get("/docs")[1]
    assert '"Shop"' in release.get("/openapi.json")[1].decode()


def test_many_requests_at_once(release):
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(16) as pool:
        assert set(pool.map(lambda _: release.get("/shop/items")[0], range(200))) == {200}
