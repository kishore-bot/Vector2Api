"""SMS and push through a real app, on SQLite. The providers are one server on
this computer. VECTOR2_TEST_NOTIFY=1 says that the modules are installed (see
tests/fixtures.sh)."""

import asyncio
import base64
import http.client
import importlib.util
import json
import logging
import os
import pathlib
import ssl
import subprocess
import sys
import threading
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs

import pytest

if not os.environ.get("VECTOR2_TEST_NOTIFY"):
    pytest.skip("VECTOR2_TEST_NOTIFY is not set", allow_module_level=True)

from vector2 import App, command, query, unit  # noqa: E402
from vector2.notify import Notifier  # noqa: E402

SID = "AC" + "0" * 32
TOKEN = "twilio-token-never-in-a-log"
GOOD, GONE, BUSY = "+15005550006", "+15005550001", "+15005550009"
TEXT = "secret-text-of-the-message"


class Provider(BaseHTTPRequestHandler):
    calls: list = []
    # What has come in, also while `open` is cleared.
    came: list = []
    # Cleared: the provider does not answer until the test sets it.
    open = threading.Event()
    busy_once = [True]

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["content-length"])).decode()
        self.came.append(self.path)
        self.open.wait(30)
        if self.path == "/token":
            return self.answer(200, {"access_token": "at", "expires_in": 3600})
        if self.path.endswith("messages:send"):
            device = json.loads(body)["message"]["token"]
            self.calls.append(("push", device))
            if device == "dead-device":
                return self.answer(404, {"error": {"details": [{"errorCode": "UNREGISTERED"}]}})
            return self.answer(200, {"name": "projects/acme-app/messages/1"})
        to = parse_qs(body)["To"][0]
        self.calls.append(("sms", to))
        if to == GONE:
            return self.answer(400, {"code": 21211, "message": f"{to} {TEXT}"})
        if to == BUSY and self.busy_once and self.busy_once.pop():
            return self.answer(429, {})
        return self.answer(201, {"sid": "SM1"})

    def answer(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


@dataclass
class Tell:
    phone: str
    fail: bool = False
    device: str = ""
    devices: int = 0
    tenant: str = "acme"


@unit(path="/")
class Shop:
    notifier: Notifier

    @command(path="/tell", public=True)
    async def tell(self, order: Tell) -> str:
        devices = [f"device-{n}" for n in range(order.devices)] or ([order.device] if order.device else None)
        ways = ["sms", "push"] if devices else ["sms"]
        await self.notifier.choose("ann", "order", ways, tenant=order.tenant)
        done = await self.notifier.send("ann", "order", "Parcel", TEXT, tenant=order.tenant, phone=order.phone,
                                        devices=devices)
        if order.fail:
            raise RuntimeError("the order is not stored")
        return done.state

    @query(path="/refused/{tenant}", public=True)
    async def refused(self, tenant: str) -> list[str]:
        return [f"{one.way} {one.receiver} {one.reason}" for one in
                await self.notifier.refused("ann", tenant=tenant)]


def _key(folder: pathlib.Path) -> None:
    """The key of the vault: the command line has no step that makes one."""
    keys = folder / ".vector" / "keys"
    keys.mkdir(parents=True, mode=0o700)
    file = keys / "dev.key"
    file.write_text(f"vector-key-1:{base64.b64encode(os.urandom(32)).decode()}\n")
    file.chmod(0o600)


def _secret(name: str, value: str) -> None:
    subprocess.run([sys.executable, "-m", "vector2", "secrets", "set", name, "--flavor", "dev"],
                   input=value, text=True, check=True)


def _app(folder: pathlib.Path, url: str) -> App:
    database = f'[db]\nkind = "sqlite"\nname = "{folder / "shop_test.db"}"'
    config = (f'[server]\nhttp_tcp = true\n{database}\n[modules]\nuse = ["db", "sqlite", "jobs", "notify"]\n'
              f'[jobs]\npoll = "100ms"\n[notify]\nsms_account = "{SID}"\nsms_sender = "+15005550000"\n'
              f'sms_url = "{url}"\nsms_per_hour = 3\npush_project = "acme-app"\npush_client_email = "a@acme.example"\n'
              f'push_url = "{url}"\npush_token_url = "{url}/token"\n')
    (folder / "vector.toml").write_text(config)
    (folder / "make_app.py").write_text("from vector2 import App\n\n\ndef make(unit):\n    return App(unit)\n")
    spec = importlib.util.spec_from_file_location("make_app", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make(Shop)


def _migrate(folder: pathlib.Path) -> None:
    """The tables of `jobs` and `notify`, made as a developer makes them."""
    (folder / "app.py").write_text(
        "from vector2 import App, unit\nfrom vector2.notify import Notifier\n\n\n@unit\nclass Shop:\n"
        "    notifier: Notifier\n\n\napp = App(Shop)\n")
    subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, check=True)


def _call(port: int, method: str, path: str, value=None):
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    connection = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=15)
    try:
        body = None if value is None else json.dumps(value)
        connection.request(method, path, body, {"content-type": "application/json"} if body else {})
        reply = connection.getresponse()
        return reply.status, reply.read()
    finally:
        connection.close()


async def _until(found, seconds=30):
    async with asyncio.timeout(seconds):
        while not found():
            await asyncio.sleep(0.05)


async def _whole_way(app: App, folder: pathlib.Path, said) -> None:
    calls = Provider.calls
    async with app.serve(port=0) as server:
        async def call(method, path, value=None):
            return await asyncio.to_thread(_call, server.port, method, path, value)

        # A command that rolls back sends nothing.
        status, _ = await call("POST", "/tell", {"phone": GOOD, "fail": True})
        assert status == 500, (status, _)
        await asyncio.sleep(2)
        assert calls == []

        # The answer of the request does not wait for the provider.
        Provider.open.clear()
        status, body = await call("POST", "/tell", {"phone": GOOD})
        assert (status, json.loads(body)) == (200, "sent") and calls == []
        Provider.open.set()
        await _until(lambda: calls == [("sms", GOOD)])

        # A number and a device refused for good: once each, and the app sees them.
        assert (await call("POST", "/tell", {"phone": GONE, "device": "dead-device"}))[0] == 200
        await _until(lambda: len(calls) == 3)
        await asyncio.sleep(3)
        assert sorted(calls[1:]) == [("push", "dead-device"), ("sms", GONE)]
        status, body = await call("GET", "/refused/acme")
        assert sorted(json.loads(body)) == ["push dead-device unregistered", f"sms {GONE} bad_number"]
        assert json.loads((await call("GET", "/refused/other"))[1]) == []

        # "Too many requests": tried again, and sent once.
        del calls[:]
        assert (await call("POST", "/tell", {"phone": BUSY}))[0] == 200
        await _until(lambda: len(calls) == 2, seconds=90)
        await asyncio.sleep(3)
        assert calls == [("sms", BUSY)] * 2

        # More than 10 devices: refused, and nothing is stored or sent.
        del calls[:]
        status, _ = await call("POST", "/tell", {"phone": GOOD, "devices": 11})
        assert 400 <= status < 500, status

        # "acme" has its 3 text messages of this hour (the rolled-back one does
        # not count). Another tenant has its own.
        status, body = await call("POST", "/tell", {"phone": GOOD})
        assert (status, json.loads(body)) == (200, "limited")
        status, body = await call("POST", "/tell", {"phone": GOOD, "tenant": "globex"})
        assert (status, json.loads(body)) == (200, "sent")
        await _until(lambda: calls == [("sms", GOOD)])
        await asyncio.sleep(2)
        assert calls == [("sms", GOOD)]

        # Another program holds the database for a moment while a message waits: it goes
        # out soon after, not half a minute later. The first one is held at the provider,
        # so the second one is still to be taken when the lock comes.
        del calls[:], Provider.came[:]
        Provider.open.clear()
        assert (await call("POST", "/tell", {"phone": GOOD, "tenant": "first"}))[0] == 200
        await _until(lambda: Provider.came)
        assert (await call("POST", "/tell", {"phone": GOOD, "tenant": "second"}))[0] == 200
        [file] = [one for one in folder.rglob("*.db") if one.stat().st_size]
        # A process of its own: the file locks of Linux do not count inside one process.
        hold = ("import sqlite3, sys; db = sqlite3.connect(sys.argv[1], isolation_level=None); "
                "db.execute('BEGIN IMMEDIATE'); print('held', flush=True); sys.stdin.read()")
        other = subprocess.Popen([sys.executable, "-c", hold, str(file)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        try:
            assert await asyncio.to_thread(other.stdout.readline) == b"held\n"
            Provider.open.set()
            await _until(lambda: "notify/sms: jobs cannot be taken" in said(), seconds=60)
        finally:
            other.communicate()
        assert calls == [("sms", GOOD)]
        await _until(lambda: len(calls) == 2, seconds=15)


def test_sms_and_push(tmp_path, monkeypatch, capfd, caplog):
    caplog.set_level(logging.DEBUG)
    provider = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    Provider.open.set()
    monkeypatch.chdir(tmp_path)
    _key(tmp_path)
    _secret("notify.sms_token", TOKEN)
    key = subprocess.run(["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"],
                         capture_output=True, text=True, check=True).stdout
    _secret("notify.push_private_key", key)
    app = _app(tmp_path, f"http://127.0.0.1:{provider.server_port}")
    _migrate(tmp_path)
    try:
        asyncio.run(_whole_way(app, tmp_path, lambda: caplog.text))
    finally:
        provider.shutdown()
    said = "".join(capfd.readouterr()) + caplog.text
    # The refusal is logged, so this search does see the log of the module.
    assert "notify/sms: not sent (bad_number)" in said
    for hidden in (GOOD, GONE, BUSY, "dead-device", TOKEN, TEXT, key.splitlines()[1]):
        assert hidden not in said
