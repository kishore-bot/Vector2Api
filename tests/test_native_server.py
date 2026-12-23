"""`vector build --native` and `vector2-server`: the pages of an app served by
Rust alone, with no Python in the process, answer as the Python-hosted server
does."""

import asyncio
import base64
import contextlib
import dataclasses
import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pytest
from test_auth import auth_material, provider, serve_provider  # noqa: F401 (fixtures)
from test_models import everything

from vector2 import _native
from vector2.api.certificate import dev_certificate
from vector2.cli.load import load_app
from vector2.cli.main import main
from vector2.cli.native_build import FORMAT, MANIFEST, VERSION, render
from vector2.config.settings import Config
from vector2.config.vault import Vault
from vector2.data.db import open_db

ROOT = Path(__file__).resolve().parents[1]
# Compared on every answer, next to the status and the body.
HEADERS = ("content-type", "www-authenticate", "retry-after")

APP = '''
from typing import Annotated, Literal

from test_models import Everything
from vector2 import App, Caller, MaxLen, Model, key, query, unit


class Ticket(Model):
    id: int = key()
    tenant: str
    name: Annotated[str, MaxLen(40)]
    state: Literal["open", "done"] = "open"
    note: str | None = None
    rank: int = 0


def mine(**route):
    return query(Ticket, **route).where(Ticket.tenant == Caller.tenant)


@unit
class Tickets:
    recent = mine(path="/").newest().filter(Ticket.state).only(Ticket.id, Ticket.name, Ticket.state).page(2, most=3)
    by_name = mine().order(Ticket.name, Ticket.id.desc()).filter(Ticket.note).page(2)
    ranked = mine(allow="tickets.audit").where(Ticket.rank >= 2).newest().page(5)
    everything = query(Everything, public=True).where(Everything.number < 2).newest().page(10)
    one = mine().get()
EXTRA

TOKENS = {"blue": Caller("blue"), "green": Caller("green", permissions=("tickets.audit",)),
          "blue-2": Caller("blue")}
app = App(Tickets, AUTH)
'''

PYTHON_ROUTE = '''
    @query
    async def count(self, caller: Caller) -> int:
        return 1
'''


@pytest.fixture(scope="session")
def server_binary():
    """The `vector2-server` of this checkout: VECTOR2_SERVER_BIN, or built with cargo."""
    if given := os.environ.get("VECTOR2_SERVER_BIN"):
        return given
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    if shutil.which("cargo") is None:
        found = [target / kind / "vector2-server" for kind in ("release", "debug")]
        if existing := [path for path in found if path.is_file()]:
            return str(existing[0])
        pytest.skip("needs cargo or VECTOR2_SERVER_BIN to build vector2-server")
    # Cargo decides whether the binary is up to date.
    subprocess.run(["cargo", "build", "-q", "--locked", "-p", "v2-server", "--bin", "vector2-server"],
                   cwd=ROOT, check=True, env=os.environ | {"CARGO_BUILD_JOBS": "2"}, timeout=1800)
    return str(target / "debug" / "vector2-server")


def project(folder: Path, database: dict, *, extra: str = "", auth: dict | None = None, flavor: str = "dev",
            settings: str = "") -> Path:
    """An app in a folder of its own, with its password in the vault of `flavor`."""
    folder.mkdir(parents=True, exist_ok=True)
    lines = ["[database]"] + [f"{name} = {json.dumps(database[name])}" for name in ("user", "port")]
    if flavor == "dev":
        lines.append(f"name = {json.dumps(database['name'])}")
    else:
        # Another flavor must not use the database of dev.
        lines += ["name = \"not_used_in_dev\"", f"[flavors.{flavor}.database]",
                  f"name = {json.dumps(database['name'])}"]
    if auth:
        lines.append("[auth]")
        lines += [f"{name} = {json.dumps(value)}" for name, value in auth.items()]
    (folder / "vector.toml").write_text("\n".join(lines) + "\n" + settings, encoding="utf-8")
    vault = Vault(folder, flavor)
    if not vault.key_file().exists():
        vault.init()
    vault.set("database.password", database["password"])
    app = APP.replace("EXTRA", extra).replace("AUTH", "" if auth else "tokens=TOKENS")
    (folder / "app.py").write_text(app, encoding="utf-8")
    return folder / "app.py"


def build(app_py: Path, monkeypatch, flavor: str = "dev") -> Path:
    monkeypatch.setenv("VECTOR_FLAVOR", flavor)
    assert main(["build", "--native", str(app_py), "--flavor", flavor]) == 0
    return app_py.parent / MANIFEST


async def fill(database, app_py: Path) -> None:
    load_app(str(app_py))  # defines Ticket
    import app as module

    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(module.Ticket, module.Everything)
        for i in range(7):
            for tenant in ("blue", "green"):
                state = "done" if i % 3 == 0 else "open"
                await db.add(module.Ticket(tenant=tenant, name=f"{tenant} {i % 4}", state=state,
                                           note="x" if i % 2 else None, rank=i % 4))
        for i in range(3):
            await db.add(everything(number=i, maybe=None if i else 5, size=None if i == 1 else everything().size))
        # Stored before `unit` had a default: both lanes fill it in.
        await db._run('UPDATE "Everything" SET size = \'{"width": 5}\'::jsonb WHERE number = 0', [])


@contextlib.asynccontextmanager
async def native(binary, manifest, tls, *options):
    """`vector2-server` on a free port. With `tls` None it gets no certificate."""
    certificate = ("--cert", tls.cert, "--key", tls.key) if tls else ()
    process = await asyncio.create_subprocess_exec(
        binary, str(manifest), "--port", "0", *certificate, *options,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
    )
    try:
        line = await asyncio.wait_for(process.stdout.readline(), 60)
        if not line.startswith(b"ready "):
            error = await asyncio.wait_for(process.stderr.read(), 10)
            pytest.fail(f"vector2-server did not start: {error.decode()}", pytrace=False)
        yield process, int(line.split()[1])
    finally:
        if process.returncode is None:
            process.terminate()
            await asyncio.wait_for(process.wait(), 20)


async def fetch(tls, port, path, token=None):
    return (await answer(tls, port, path, token))[1:]


async def answer(tls, port, path, token=None, version="--http3-only"):
    """The protocol, such as HTTP/2, then the status, headers and body."""
    command = [version if part == "--http3-only" else part for part in tls.curl(port, path, "-i", token=token)]
    process = await asyncio.create_subprocess_exec(*command, stdout=asyncio.subprocess.PIPE)
    out, _ = await process.communicate()
    head, _, body = out.partition(b"\r\n\r\n")
    if not head:
        return None, 0, {}, ""  # nothing listens there (yet)
    lines = head.decode().split("\r\n")
    protocol, status = lines[0].split()[0], int(lines[0].split()[1])
    found = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        found[name.strip().lower()] = value.strip()
    return protocol, status, {name: found.get(name) for name in HEADERS}, body.decode()


def high_water(pid: int) -> int:
    """VmHWM, the most resident memory so far, in kB."""
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1])
    raise AssertionError("no VmHWM")


async def test_the_same_answers_as_the_python_hosted_server(
    server_binary, database, tls, monkeypatch, tmp_path,
) -> None:
    app_py = project(tmp_path, database)
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch)
    raw = manifest.read_bytes()
    assert raw.startswith(f"{FORMAT} {VERSION} sha256:".encode())
    data = json.loads(raw.split(b"\n", 1)[1])
    # Neither the password nor a token is in the file, only the digests of the tokens.
    assert database["password"].encode() not in raw and b"blue-2" not in raw
    assert data["auth"]["tokens"] == [
        {"sha256": hashlib.sha256(token.encode()).hexdigest(), "tenant": tenant, "permissions": permissions}
        for token, tenant, permissions in (("blue", "blue", []), ("green", "green", ["tickets.audit"]),
                                           ("blue-2", "blue", []))
    ]
    assert [route["name"] for route in data["routes"] if route["page"]] == [
        "Tickets.by_name", "Tickets.everything", "Tickets.ranked", "Tickets.recent"]
    assert data["database"]["password"] == "database.password" and data["missing"] == []

    hosted_app = load_app(str(app_py))
    async with native(server_binary, manifest, tls) as (process, port), hosted_app.serve(**tls.files) as hosted:
        idle = high_water(process.pid)
        cases = [
            ("/tickets", "blue"), ("/tickets", "green"), ("/tickets", "blue-2"),
            ("/tickets?limit=1", "blue"), ("/tickets?limit=3", "green"),
            ("/tickets?state=done", "green"), ("/tickets?state=open&limit=3", "blue"),
            ("/tickets/by-name", "blue"), ("/tickets/by-name?note=x&limit=1", "green"),
            ("/tickets/ranked", "green"),
            ("/tickets/everything", None), ("/tickets/everything?limit=1", None),
            # Refused: no token, a wrong one, no permission.
            ("/tickets", None), ("/tickets", "red"), ("/tickets/ranked", "blue"),
            # The row limit and other bad parameters.
            ("/tickets?limit=4", "blue"), ("/tickets?limit=0", "blue"), ("/tickets?limit=x", "blue"),
            ("/tickets?cursor=MToz!", "blue"), ("/tickets?cursor=", "blue"), ("/tickets?cursor=Mjox", "blue"),
            ("/tickets?state=lost", "blue"), ("/tickets?tenant=green", "blue"), ("/tickets?limit=1&limit=2", "blue"),
            ("/tickets/nothing", "blue"),
            # One row by its key: another tenant's is 404, as one that never was.
            ("/tickets/1", "blue"), ("/tickets/2", "blue"), ("/tickets/2", "green"), ("/tickets/999", "blue"),
            ("/tickets/1", None), ("/tickets/1", "red"),
            # The API document of dev, the same bytes from both hosts.
            ("/openapi.json", None), ("/openapi.json?x=1", "blue"),
        ]
        # Page after page, also with a cursor of another tenant, which shows nothing of it.
        for token in ("blue", "green"):
            cursor = None
            for _ in range(10):
                path = "/tickets?limit=2" + (f"&cursor={cursor}" if cursor else "")
                status, _, body = await fetch(tls, port, path, token)
                assert status == 200, body
                cases.append((path, token))
                cases.append((path, "green" if token == "blue" else "blue"))
                cursor = json.loads(body)["next_cursor"]
                if cursor is None:
                    break
        for path, token in cases:
            mine = await fetch(tls, port, path, token)
            theirs = await fetch(tls, hosted.port, path, token)
            assert mine == theirs, (path, token)
        statuses = {(await fetch(tls, port, path, token))[0] for path, token in cases}
        assert statuses == {200, 400, 401, 403, 404}
        # Only the caller's tenant.
        _, _, body = await fetch(tls, port, "/tickets?limit=3", "green")
        assert {row["name"].split()[0] for row in json.loads(body)["rows"]} == {"green"}

        # A short load, many connections at once, then the most memory so far.
        seconds = load(port, tls)
        loaded = high_water(process.pid)
    report = {"native": {"idle_kb": idle, "loaded_kb": loaded, "seconds": seconds}, "requests": LOAD}
    if path := os.environ.get("VECTOR2_RSS_REPORT"):
        # The same app and load in the Python-hosted server, in a process of its own.
        report["python_hosted"] = await hosted_memory(app_py, tls)
        Path(path).write_text(json.dumps(report) + "\n", encoding="utf-8")
    # Python with asyncio is 38 MB or more. Without it, far less.
    assert loaded < 30_000, report


LOAD = 600


def load(port, tls) -> float:
    """LOAD requests, each on a new connection, 32 at a time. Returns the seconds."""
    url = f"https://localhost:{port}/tickets?limit=3"

    def one(_):
        return _native.call("GET", url, [("authorization", "Bearer blue")], b"", tls.cert, 10.0)[0]

    started = time.monotonic()
    with ThreadPoolExecutor(32) as pool:
        codes = list(pool.map(one, range(LOAD)))
    assert codes == [200] * LOAD
    return round(time.monotonic() - started, 2)


async def hosted_memory(app_py, tls) -> dict:
    """The Python-hosted server of the app in a process of its own. Without the
    page of `Everything`, whose module imports pytest, so only the app counts."""
    plain = app_py.with_name("plain_app.py")
    plain.write_text("\n".join(line for line in app_py.read_text().splitlines() if "Everything" not in line))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    code = ("import sys; from vector2.cli.load import load_app; "
            "load_app(sys.argv[1]).run('127.0.0.1', int(sys.argv[2]), cert=sys.argv[3], key=sys.argv[4])")
    process = await asyncio.create_subprocess_exec(
        sys.executable, "-c", code, str(plain), str(port), tls.cert, tls.key,
        env=os.environ | {"VECTOR_FLAVOR": "dev"},
        stdout=asyncio.subprocess.DEVNULL, stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        for _ in range(300):
            if process.returncode is None and (await fetch(tls, port, "/tickets", "blue"))[0] == 200:
                break
            await asyncio.sleep(0.1)
        idle = high_water(process.pid)
        seconds = await asyncio.to_thread(load, port, tls)
        return {"idle_kb": idle, "loaded_kb": high_water(process.pid), "seconds": seconds}
    finally:
        process.terminate()
        await asyncio.wait_for(process.wait(), 20)


async def test_the_same_tenant_limits(server_binary, database, tls, monkeypatch, tmp_path) -> None:
    app_py = project(tmp_path, database, settings="[limits]\ntenant_rate = 0.2\ntenant_burst = 1\n")
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch)
    hosted_app = load_app(str(app_py))
    async with native(server_binary, manifest, tls) as (_, port), hosted_app.serve(**tls.files) as hosted:
        mine = [await fetch(tls, port, "/tickets", "blue") for _ in range(2)]
        theirs = [await fetch(tls, hosted.port, "/tickets", "blue") for _ in range(2)]
        # Another tenant has its own rate.
        mine.append(await fetch(tls, port, "/tickets", "green"))
        theirs.append(await fetch(tls, hosted.port, "/tickets", "green"))
    assert [answer[0] for answer in mine] == [200, 429, 200]
    assert mine[1][1]["retry-after"] == "5"
    assert mine == theirs


async def test_python_routes_need_allow_partial(server_binary, database, tls, monkeypatch, tmp_path) -> None:
    app_py = project(tmp_path, database, extra=PYTHON_ROUTE)
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch)
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    (python,) = [route for route in data["routes"]
                 if route["page"] is None and route["row"] is None and route["fixed"] is None]
    assert (python["name"], python["reason"]) == ("Tickets.count", "it runs a Python handler")

    refused = subprocess.run([server_binary, str(manifest), "--port", "0", "--cert", tls.cert, "--key", tls.key],
                             capture_output=True, text=True, timeout=60)
    assert refused.returncode == 1
    assert "GET /tickets/count (Tickets.count): it runs a Python handler" in refused.stderr
    assert "--allow-partial" in refused.stderr

    async with native(server_binary, manifest, tls, "--allow-partial") as (_, port):
        status, headers, body = await fetch(tls, port, "/tickets/count?any=thing", "blue")
        assert (status, headers["content-type"]) == (501, "application/json")
        assert json.loads(body)["error"] == {
            "code": "E_NOT_NATIVE",
            "message": "Tickets.count needs Python, and this server runs only the native parts of the app"}
        assert (await fetch(tls, port, "/tickets/count"))[0] == 401
        assert (await fetch(tls, port, "/tickets?limit=1", "blue"))[0] == 200


async def test_a_changed_manifest_or_another_key_is_refused(
    server_binary, database, tls, monkeypatch, tmp_path,
) -> None:
    app_py = project(tmp_path, database)
    manifest = build(app_py, monkeypatch)
    start = [server_binary, str(manifest), "--port", "0", "--cert", tls.cert, "--key", tls.key]

    original = manifest.read_bytes()
    manifest.write_bytes(original.replace(b'"pool": 30', b'"pool": 31'))
    changed = subprocess.run(start, capture_output=True, text=True, timeout=60)
    assert changed.returncode == 1 and "changed after export" in changed.stderr

    manifest.write_bytes(original)
    key = Vault(app_py.parent, "dev").key_file()
    key.write_text("vector-key-1:" + base64.b64encode(os.urandom(32)).decode() + "\n")
    wrong = subprocess.run(start, capture_output=True, text=True, timeout=60)
    assert wrong.returncode == 1 and "cannot open database.password for dev" in wrong.stderr

    other = subprocess.run(start, capture_output=True, text=True, timeout=60,
                           env=os.environ | {"VECTOR_FLAVOR": "release"})
    assert other.returncode == 1 and "built for dev" in other.stderr


async def test_provider_tokens_in_release(  # noqa: F811 (provider)
    server_binary, database, tls, provider, monkeypatch, tmp_path,
) -> None:
    auth = provider.config(discovery=True)["auth"]
    server = f"[server]\ncert = {json.dumps(tls.cert)}\nkey = {json.dumps(tls.key)}\n"
    app_py = project(tmp_path, database, auth=auth, flavor="release", settings=server)
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch, "release")
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    assert data["auth"]["kind"] == "oidc" and data["auth"]["jwks_uri"] is None
    assert (data["flavor"], data["database"]["name"]) == ("release", database["name"])

    hosted_app = load_app(str(app_py))
    blue = provider.token()
    green = provider.token(tenant="green", permissions=["tickets.audit"])
    stranger = provider.rotated.token(provider.claims(), kid="first")
    async with native(server_binary, manifest, tls) as (_, port), hosted_app.serve(**tls.files) as hosted:
        for path, token in [("/tickets", blue), ("/tickets?limit=3", green), ("/tickets/ranked", green),
                            ("/tickets/ranked", blue), ("/tickets", stranger), ("/tickets", None),
                            ("/tickets?state=done", green)]:
            mine = await fetch(tls, port, path, token)
            theirs = await fetch(tls, hosted.port, path, token)
            assert mine == theirs, path
        assert (await fetch(tls, port, "/tickets", blue))[0] == 200
        assert (await fetch(tls, port, "/tickets/ranked", blue))[0] == 403


async def test_http1_and_http2_answer_as_http3(server_binary, database, tls, monkeypatch, tmp_path) -> None:
    app_py = project(tmp_path, database, settings="[server]\nhttp_tcp = true\n")
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch)
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    assert data["server"]["http_tcp"] is True and data["missing"] == []
    async with native(server_binary, manifest, tls) as (_, port):
        cases = [("/tickets", "blue"), ("/tickets?limit=1", "green"), ("/tickets/everything", None),
                 ("/tickets", None), ("/tickets/ranked", "blue"), ("/tickets?limit=x", "blue"),
                 ("/tickets/nothing", "blue"), ("/tickets/999", "blue")]
        for path, token in cases:
            http3 = await answer(tls, port, path, token)
            assert http3[0] == "HTTP/3", (path, token)
            for version, protocol in (("--http1.1", "HTTP/1.1"), ("--http2", "HTTP/2")):
                assert await answer(tls, port, path, token, version) == (protocol, *http3[1:]), (version, path)
        statuses = {(await answer(tls, port, path, token, "--http2"))[1] for path, token in cases}
        assert statuses == {200, 400, 401, 403, 404}


def test_other_protocols_still_need_python(database, monkeypatch, tmp_path) -> None:
    settings = '[server]\nhttp_tcp = true\nwebsocket_origins = ["https://localhost"]\n'
    manifest = build(project(tmp_path, database, settings=settings), monkeypatch)
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    assert data["server"]["http_tcp"] is True
    assert data["missing"] == [{"part": "[server] websocket_origins",
                                "reason": "vector2-server does not serve this protocol"}]


async def test_dev_uses_the_certificate_of_vector_run(server_binary, database, tls, monkeypatch, tmp_path) -> None:
    app_py = project(tmp_path, database)
    await fill(database, app_py)
    manifest = build(app_py, monkeypatch)
    home = tmp_path / ".vector"
    cert, key = home / "cert.pem", home / "key.pem"
    assert not cert.exists()
    mine = dataclasses.replace(tls, cert=str(cert), key=str(key))
    async with native(server_binary, manifest, None) as (_, port):
        assert (await fetch(mine, port, "/tickets?limit=1", "blue"))[0] == 200
        # Without [server] http_tcp, nothing listens on TCP.
        assert (await answer(mine, port, "/tickets", "blue", "--http1.1"))[1] == 0
    assert (cert.stat().st_mode & 0o777, key.stat().st_mode & 0o777) == (0o600, 0o600)
    assert (home / ".gitignore").read_text() == "*\n"
    made = cert.read_bytes()
    # `vector run` keeps the pair of vector2-server, and vector2-server the one of `vector run`.
    assert dev_certificate(tmp_path) == (cert, key) and cert.read_bytes() == made
    cert.unlink()
    dev_certificate(tmp_path)
    made = cert.read_bytes()
    async with native(server_binary, manifest, None) as (_, port):
        assert (await fetch(mine, port, "/tickets?limit=1", "blue"))[0] == 200
    assert cert.read_bytes() == made
    # Older than 300 days: a new one.
    old = time.time() - 301 * 86400
    os.utime(cert, (old, old))
    async with native(server_binary, manifest, None) as (_, port):
        assert (await fetch(mine, port, "/tickets?limit=1", "blue"))[0] == 200
    assert cert.read_bytes() != made


def test_other_flavors_need_a_certificate(server_binary, database, monkeypatch, tmp_path) -> None:
    manifest = build(project(tmp_path, database), monkeypatch)
    half = subprocess.run([server_binary, str(manifest), "--port", "0", "--cert", "x.pem"],
                          capture_output=True, text=True, timeout=60)
    assert half.returncode == 1 and "give --cert and --key" in half.stderr
    # As if release had been built without cert and key, which `vector build` refuses.
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    data.update(flavor="release", auth=None)
    manifest.write_bytes(render(data))
    refused = subprocess.run([server_binary, str(manifest), "--port", "0"], capture_output=True, text=True,
                             timeout=60, env=os.environ | {"VECTOR_FLAVOR": "release"})
    assert refused.returncode == 1
    assert "release needs a certificate. Set cert and key in [flavors.release.server]" in refused.stderr
    assert not (tmp_path / ".vector" / "cert.pem").exists()


WRITES_APP = '''
from typing import Annotated

from vector2 import App, Caller, Deleted, MaxLen, Model, Unique, key, query, unit, version


class Memo(Model, tenant=True, table="native_memos"):
    id: int = key()
    tenant_id: str
    title: Annotated[str, MaxLen(40), Unique()]
    rank: int = 0
    version: int = version()
    deleted_at: Deleted = None


@unit
class Memos:
    one = query(Memo).get()
    create = query(Memo).create(Memo.title, Memo.rank)
    change = query(Memo).update(Memo.rank)
    remove = query(Memo).delete()


app = App(Memos, tokens={"blue": Caller("blue"), "green": Caller("green")})
'''


async def call(tls, port, method, path, body=None, token="blue"):
    """Status, the headers of HEADERS, and the body."""
    options = ["-i", "-X", method]
    if body is not None:
        options += ["-H", "content-type: application/json", "--data-binary", json.dumps(body)]
    process = await asyncio.create_subprocess_exec(*tls.curl(port, path, *options, token=token),
                                                   stdout=asyncio.subprocess.PIPE)
    out, _ = await process.communicate()
    head, _, text = out.partition(b"\r\n\r\n")
    lines = head.decode().split("\r\n")
    found = {name.strip().lower(): value.strip() for name, _, value in (line.partition(":") for line in lines[1:])}
    return int(lines[0].split()[1]), {name: found.get(name) for name in HEADERS}, text.decode()


async def test_declared_writes_in_both_hosts(server_binary, database, tls, monkeypatch, tmp_path) -> None:
    app_py = project(tmp_path, database)
    app_py.write_text(WRITES_APP, encoding="utf-8")
    load_app(str(app_py))
    module = sys.modules["app"]
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(module.Memo)
    manifest = build(app_py, monkeypatch)
    data = json.loads(manifest.read_bytes().split(b"\n", 1)[1])
    assert [(route["method"], route["row"]["kind"]) for route in data["routes"] if route["fixed"] is None] == [
        ("PATCH", "update"), ("POST", "create"), ("GET", "get"), ("DELETE", "delete")]
    assert data["missing"] == [] and data["database"] is not None

    def without(answer, *names):
        status, headers, body = answer
        value = json.loads(body)
        if status == 200 and isinstance(value, dict):
            for name in names:
                value.pop(name)
        return status, headers, value

    hosted_app = load_app(str(app_py))
    async with native(server_binary, manifest, tls) as (_, port), hosted_app.serve(**tls.files) as hosted:
        both = (port, hosted.port)
        made = [await call(tls, p, "POST", "/memos", {"title": f"t{p}", "rank": 1}) for p in both]
        assert without(made[0], "id", "title") == without(made[1], "id", "title")
        assert made[0][0] == 200 and made[0][1]["content-type"] == "application/json"
        mine, theirs = (json.loads(answer[2])["id"] for answer in made)
        # The same refusals, which change nothing.
        for method, path, body, token in [
            ("POST", "/memos", {"title": f"t{port}"}, "blue"),
            ("POST", "/memos", {"title": "x" * 41}, "blue"),
            ("POST", "/memos", {"title": "a", "tenant_id": "green"}, "blue"),
            ("POST", "/memos", {"title": "a"}, None),
            ("GET", f"/memos/{mine}", None, "green"),
            ("PATCH", f"/memos/{mine}", {"version": 1, "rank": 5}, "green"),
            ("PATCH", f"/memos/{mine}", {"rank": 5}, "blue"),
            ("PATCH", f"/memos/{mine}", {"version": 1}, "blue"),
            ("PATCH", f"/memos/{mine}", {"version": 1, "rank": "x"}, "blue"),
            ("DELETE", f"/memos/{mine}", None, "blue"),
            ("DELETE", f"/memos/{mine}?version=1", None, "green"),
            ("DELETE", "/memos/999?version=1", None, "blue"),
        ]:
            answers = [await call(tls, p, method, path, body, token) for p in both]
            assert answers[0] == answers[1], (method, path, body, token)
        changed = [await call(tls, p, "PATCH", f"/memos/{key}", {"version": 1, "rank": 2})
                   for p, key in zip(both, (mine, theirs))]
        assert without(changed[0], "id", "title") == without(changed[1], "id", "title")
        assert json.loads(changed[0][2])["version"] == 2
        # Stale now, in both.
        stale = [await call(tls, p, "PATCH", f"/memos/{mine}", {"version": 1, "rank": 3}) for p in both]
        assert stale[0] == stale[1] and stale[0][0] == 409
        gone = [await call(tls, p, "DELETE", f"/memos/{key}?version=2") for p, key in zip(both, (mine, theirs))]
        assert gone[0] == gone[1] == (200, gone[0][1], "null")
        for key in (mine, theirs):
            answers = [await call(tls, p, "GET", f"/memos/{key}") for p in both]
            assert answers[0] == answers[1] and answers[0][0] == 404
