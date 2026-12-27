"""The whole way of a `@webhook`: signed call, 200, the method runs once.
VECTOR2_TEST_WEBHOOKS_DB holds the `[db]` lines of vector.toml; without it the
test is skipped."""

import asyncio
import base64
import hashlib
import hmac
import http.client
import importlib.util
import json
import os
import pathlib
import ssl
import subprocess
import sys
import time
from dataclasses import dataclass

import pytest
import vector2

_ROOT = pathlib.Path(__file__).resolve().parents[4]
_FOLDER = str(_ROOT / "modules" / "connect" / "webhooks" / "python" / "vector2")
if importlib.util.find_spec("vector2.webhooks") is None and _FOLDER not in vector2.__path__:
    vector2.__path__.append(_FOLDER)

from vector2 import App, StartupError, unit  # noqa: E402
from vector2.webhooks import Delivery, Stripe, webhook  # noqa: E402

DATABASE = os.environ.get("VECTOR2_TEST_WEBHOOKS_DB", "")
SECRET = "whsec_0123456789abcdef0123456789abcdef"
SEEN: list = []


@dataclass
class Data:
    amount: int


@dataclass
class PaymentEvent:
    id: str
    type: str
    data: Data


@unit
class Billing:
    @webhook("/stripe", sender=Stripe, kinds=("payment.paid",))
    async def paid(self, event: PaymentEvent, delivery: Delivery) -> None:
        SEEN.append((event.data.amount, delivery.id, delivery.kind))


def test_a_sender_only_declares():
    class Checks(Stripe):
        def signed(self, body):
            return True

    with pytest.raises(StartupError, match="only declares"):
        webhook("/a", sender=Checks)
    with pytest.raises(StartupError, match="needs sender="):
        webhook("/a")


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


def _post(port: int, body: bytes, headers: dict) -> int:
    context = ssl.create_default_context()
    context.check_hostname, context.verify_mode = False, ssl.CERT_NONE
    connection = http.client.HTTPSConnection("127.0.0.1", port, context=context, timeout=10)
    try:
        connection.request("POST", "/stripe", body, headers)
        return connection.getresponse().status
    finally:
        connection.close()


def _signed(body: bytes) -> dict:
    stamp = int(time.time())
    value = hmac.new(SECRET.encode(), f"{stamp}.".encode() + body, hashlib.sha256).hexdigest()
    return {"stripe-signature": f"t={stamp},v1={value}"}


def _app(folder: pathlib.Path) -> App:
    """An app reads `vector.toml` and the vault beside the file that makes it;
    a config given as text has no vault."""
    config = (f'[server]\nhttp_tcp = true\n{DATABASE}\n[modules]\nuse = ["db", "sqlite", "jobs", "webhooks"]\n'
              '[jobs]\npoll = "100ms"\n[webhooks.stripe]\nkind = "webhooks"\n')
    (folder / "vector.toml").write_text(config)
    (folder / "make_app.py").write_text("from vector2 import App\n\n\ndef make(unit):\n    return App(unit)\n")
    spec = importlib.util.spec_from_file_location("make_app", folder / "make_app.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.make(Billing)


async def _whole_way(app: App) -> None:
    body = json.dumps({"id": "evt_1", "type": "payment.paid", "livemode": False, "data": {"amount": 5}}).encode()
    async with app.serve(port=0) as server:
        async def send(body, headers):
            return await asyncio.to_thread(_post, server.port, body, headers)

        assert await send(body, {}) == 401
        assert await send(body + b" ", _signed(body)) == 401
        assert SEEN == []
        assert await send(body, _signed(body)) == 200
        assert await send(body, _signed(body)) == 200
        async with asyncio.timeout(20):
            while not SEEN:
                await asyncio.sleep(0.05)
        await asyncio.sleep(1)
        assert SEEN == [(5, "evt_1", "payment.paid")]


@pytest.mark.skipif(not DATABASE, reason="VECTOR2_TEST_WEBHOOKS_DB is not set")
def test_a_signed_call_runs_the_method_once(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    _key(tmp_path)
    _secret("webhooks.data", base64.b64encode(os.urandom(32)).decode())
    _secret("webhooks.stripe.secret", SECRET)
    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    asyncio.run(_whole_way(_app(tmp_path)), loop_factory=factory)
