"""Two-step login, passkeys and "forgot password", on every database."""

import asyncio
import base64
import contextlib
import hashlib
import json
import secrets
import time

import pytest

from test_login import PASSWORD, SITE, tables, world
from test_one_orm import target
from vector2 import App, _native
from vector2.config.secret import Secret
from vector2.config.settings import Config
from vector2.core.errors import Forbidden
from vector2.data.db import open_db
from vector2.login import (
    CODE_NEEDED,
    Login,
    LoginKeys,
    PasskeySignIn,
    PasswordReset,
    SignIn,
    TwoStepSignIn,
    codes,
)
from vector2.login.reset_routes import ResetPage
from vector2.login.stored import MODELS
from vector2.mail.send import Mailer
from vector2.testing import TestApp

__all__ = ["target"]
NEW = "another long password"
RP = "shop.example.com"


def data_keys():
    return LoginKeys(data=Secret(base64.b64encode(_native.new_key()).decode()))


def two_step(target, monkeypatch):
    return world(target, monkeypatch, units=(TwoStepSignIn,), extra=(data_keys(),), totp=True)


def test_the_codes_of_rfc_6238():
    secret = b"12345678901234567890"
    assert codes.code_at(secret, 59 // 30) == "287082"
    assert codes.code_at(secret, 1111111109 // 30) == "081804"
    step = 1000
    now = step * 30 + 5
    good = codes.code_at(secret, step)
    assert codes.matching_step(secret, good, now, 0) == step
    assert codes.matching_step(secret, good, now, step) is None  # used already
    assert codes.matching_step(secret, good, now + 90, 0) is None  # too old
    assert codes.matching_step(secret, "12345", now, 0) is None


async def enrol(go, name):
    """Turns two-step login on. Returns the secret, the recovery codes and the clock."""
    now = [int(time.time())]
    go.accounts._clock = lambda: now[0]
    token = (await go.sign_up(name))["access_token"]
    assert await go.status("TwoStepSignIn.start", {"password": "wrong wrong wrong"}, token) == 403
    made = await go.ok("TwoStepSignIn.start", {"password": PASSWORD}, token)
    assert made["uri"].startswith("otpauth://totp/")
    secret = base64.b32decode(made["secret"] + "=" * (-len(made["secret"]) % 8))
    assert await go.status("TwoStepSignIn.confirm", {"code": "000000x"}, token) == 403
    assert (await go.log_in(name)).status == 200  # not on before a first code
    recovery = await go.ok("TwoStepSignIn.confirm", {"code": codes.code_at(secret, now[0] // 30)}, token)
    return secret, recovery, now


async def code_log_in(go, name, code, password=PASSWORD):
    return await go.call("SignIn.log_in", {"username": f"{name}-{go.tenant}", "password": password, "code": code})


async def test_two_step_login(target, monkeypatch):
    async with two_step(target, monkeypatch) as go:
        secret, recovery, now = await enrol(go, "ann")
        assert len(set(recovery)) == 10
        asked = await go.log_in("ann")
        assert asked.status == 403 and asked.json["error"]["message"] == CODE_NEEDED
        # The wrong password says nothing about the second step.
        assert (await go.log_in("ann", "not the password")).json["error"]["message"] != CODE_NEEDED
        used = codes.code_at(secret, now[0] // 30)
        assert (await code_log_in(go, "ann", used)).status == 403  # it confirmed already
        now[0] += 30
        fresh = codes.code_at(secret, now[0] // 30)
        assert (await code_log_in(go, "ann", fresh)).status == 200
        assert (await code_log_in(go, "ann", fresh)).status == 403
        assert (await code_log_in(go, "ann", recovery[0].upper())).status == 200
        assert (await code_log_in(go, "ann", recovery[0])).status == 403
        row = await go.accounts.db.find(MODELS[4], (await go.ok("SignIn.me", token=(await code_log_in(
            go, "ann", recovery[1])).json["access_token"]))["id"], fresh=True)
        assert secret.hex() not in row.sealed


async def test_two_logins_cannot_use_one_code(target, monkeypatch):
    async with two_step(target, monkeypatch) as go:
        secret, recovery, now = await enrol(go, "ann")
        now[0] += 30
        for code in (codes.code_at(secret, now[0] // 30), recovery[0]):
            found = await asyncio.gather(*(code_log_in(go, "ann", code) for _ in range(3)))
            statuses = [reply.status for reply in found]
            assert statuses.count(200) == 1, statuses


async def test_wrong_codes_lock_and_it_can_be_turned_off(target, monkeypatch):
    async with two_step(target, monkeypatch) as go:
        secret, recovery, now = await enrol(go, "ann")
        now[0] += 30
        token = (await code_log_in(go, "ann", recovery[0])).json["access_token"]
        off = {"password": PASSWORD, "code": ""}
        assert await go.status("TwoStepSignIn.stop", off, token) == 403
        await go.ok("TwoStepSignIn.stop", off | {"code": recovery[1]}, token)
        assert (await go.log_in("ann")).status == 200
        secret, recovery, now = await enrol(go, "bob")
        now[0] += 30
        for _ in range(5):
            assert (await code_log_in(go, "bob", "000000")).status == 403
        assert (await code_log_in(go, "bob", codes.code_at(secret, now[0] // 30))).status == 403  # locked


# A passkey device, written here so the checks of the server are tested against the standard.


def cbor(value) -> bytes:
    def head(kind, number):
        if number < 24:
            return bytes([kind << 5 | number])
        size = 1 if number < 256 else 2
        return bytes([kind << 5 | (23 + size)]) + number.to_bytes(size, "big")

    if isinstance(value, int):
        return head(0, value) if value >= 0 else head(1, -1 - value)
    if isinstance(value, bytes):
        return head(2, len(value)) + value
    if isinstance(value, str):
        return head(3, len(value.encode())) + value.encode()
    return head(5, len(value)) + b"".join(cbor(key) + cbor(item) for key, item in value.items())


P = 2**255 - 19
ORDER = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P


def _add(a, b):
    """Points of Ed25519 in extended coordinates, as in RFC 8032."""
    x = (a[1] - a[0]) * (b[1] - b[0]) % P
    y = (a[1] + a[0]) * (b[1] + b[0]) % P
    t = 2 * a[3] * b[3] * D % P
    z = 2 * a[2] * b[2] % P
    e, f, g, h = y - x, z - t, z + t, y + x
    return e * f % P, g * h % P, f * g % P, e * h % P


def _times(number, point):
    found = (0, 1, 1, 0)
    while number:
        if number & 1:
            found = _add(found, point)
        point = _add(point, point)
        number >>= 1
    return found


def _base():
    y = 4 * pow(5, P - 2, P) % P
    x2 = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(x2, (P + 3) // 8, P)
    if (x * x - x2) % P:
        x = x * pow(2, (P - 1) // 4, P) % P
    if x & 1:
        x = P - x
    return x, y, 1, x * y % P


def _packed(point):
    z = pow(point[2], P - 2, P)
    x, y = point[0] * z % P, point[1] * z % P
    return (y | (x & 1) << 255).to_bytes(32, "little")


class Ed25519:
    algorithm = -8

    def __init__(self):
        found = hashlib.sha512(secrets.token_bytes(32)).digest()
        self.a = int.from_bytes(found[:32], "little") & ((1 << 254) - 8) | (1 << 254)
        self.prefix = found[32:]
        self.public = _packed(_times(self.a, _base()))

    def cose(self):
        return {1: 1, 3: -8, -1: 6, -2: self.public}

    def sign(self, message):
        r = int.from_bytes(hashlib.sha512(self.prefix + message).digest(), "little") % ORDER
        big_r = _packed(_times(r, _base()))
        k = int.from_bytes(hashlib.sha512(big_r + self.public + message).digest(), "little")
        return big_r + ((r + k * self.a) % ORDER).to_bytes(32, "little")


class Es256:
    algorithm = -7

    def __init__(self):
        self.key = _native.SigningKey(_native.SigningKey.generate())

    def cose(self):
        point = self.key.public()
        return {1: 2, 3: -7, -1: 1, -2: point[1:33], -3: point[33:]}

    def sign(self, message):
        raw = self.key.sign(message)
        numbers = b""
        for part in (raw[:32], raw[32:]):
            body = part.lstrip(b"\0") or b"\0"
            body = b"\0" + body if body[0] & 0x80 else body
            numbers += b"\x02" + bytes([len(body)]) + body
        return b"\x30" + bytes([len(numbers)]) + numbers


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


class Device:
    def __init__(self, kind):
        self.key, self.id, self.counter = kind(), secrets.token_bytes(16), 0

    def _client(self, kind, challenge, origin):
        return json.dumps({"type": kind, "challenge": challenge, "origin": origin}).encode()

    def _data(self, flags, rp):
        return hashlib.sha256(rp.encode()).digest() + bytes([flags]) + self.counter.to_bytes(4, "big")

    def register(self, challenge, *, origin=SITE, rp=RP, flags=0x45, kind="webauthn.create", fmt="none"):
        data = self._data(flags, rp) + bytes(16) + len(self.id).to_bytes(2, "big") + self.id + cbor(self.key.cose())
        attestation = cbor({"fmt": fmt, "attStmt": {}, "authData": data})
        return {"name": "phone", "client_data": b64(self._client(kind, challenge, origin)),
                "attestation": b64(attestation)}

    def sign_in(self, challenge, *, origin=SITE, rp=RP, flags=0x05, kind="webauthn.get", counter=None):
        self.counter = self.counter + 1 if counter is None else counter
        client = self._client(kind, challenge, origin)
        data = self._data(flags, rp)
        return {"credential_id": b64(self.id), "client_data": b64(client), "authenticator_data": b64(data),
                "signature": b64(self.key.sign(data + hashlib.sha256(client).digest()))}


def passkeys(target, monkeypatch):
    return world(target, monkeypatch, units=(PasskeySignIn,), passkeys=RP, origins=(SITE,))


async def add(go, token, device, **wrong):
    asked = await go.ok("PasskeySignIn.options", {"password": PASSWORD}, token)
    return await go.call("PasskeySignIn.add", device.register(asked["challenge"], **wrong), token)


async def challenge(go):
    return (await go.ok("PasskeySignIn.login_options"))["challenge"]


async def enter(go, device, asked=None, **wrong):
    return await go.call("PasskeySignIn.log_in", device.sign_in(asked or await challenge(go), **wrong))


@pytest.mark.parametrize("kind", [Es256, Ed25519])
async def test_a_passkey_logs_in(target, monkeypatch, kind):
    async with passkeys(target, monkeypatch) as go:
        token = (await go.sign_up("ann"))["access_token"]
        device = Device(kind)
        assert (await add(go, token, device)).status == 200
        asked = await challenge(go)
        signed = device.sign_in(asked)
        reply = await go.call("PasskeySignIn.log_in", signed)
        assert reply.status == 200
        me = await go.ok("SignIn.me", token=reply.json["access_token"])
        assert me["username"] == f"ann-{go.tenant}"
        assert (await go.call("PasskeySignIn.log_in", signed)).status == 403  # replayed
        assert (await enter(go, device, asked)).status == 403  # the challenge is used up
        assert (await enter(go, device)).status == 200


async def test_a_wrong_passkey_answer_is_refused(target, monkeypatch):
    async with passkeys(target, monkeypatch) as go:
        token = (await go.sign_up("ann"))["access_token"]
        for wrong in ({"origin": "https://evil.example"}, {"rp": "evil.example"}, {"flags": 0x41},
                      {"flags": 0x44}, {"flags": 0x05}, {"kind": "webauthn.get"}, {"fmt": "packed"}):
            assert (await add(go, token, Device(Es256), **wrong)).status == 403, wrong
        login_challenge = await challenge(go)
        made = Device(Es256)
        assert (await go.call("PasskeySignIn.add", made.register(login_challenge), token)).status == 403
        assert await go.status("PasskeySignIn.options", {"password": "wrong wrong wrong"}, token) == 403
        device = Device(Es256)
        device.counter = 5
        assert (await add(go, token, device)).status == 200
        for wrong in ({"origin": "https://evil.example"}, {"rp": "evil.example"}, {"flags": 0x01},
                      {"flags": 0x04}, {"kind": "webauthn.create"}, {"counter": 5}, {"counter": 4}, {"counter": 0}):
            assert (await enter(go, device, **wrong)).status == 403, wrong
        assert (await enter(go, device, counter=6)).status == 200
        stolen = Device(Es256)
        stolen.id = device.id  # the right id, another key
        assert (await enter(go, stolen, counter=9)).status == 403
        assert (await enter(go, Device(Es256))).status == 403
        for junk in ("", "!!", "AAAA", b64(b"\xa3" * 50), b64(b"[" * 3000)):
            body = device.sign_in(await challenge(go)) | {"client_data": junk}
            assert (await go.call("PasskeySignIn.log_in", body)).status == 403, junk[:10]
        go.accounts._clock = lambda: time.time() - 400
        old = await challenge(go)
        go.accounts._clock = time.time
        assert (await enter(go, device, old, counter=20)).status == 403  # too old


async def test_only_the_owner_manages_passkeys(target, monkeypatch):
    async with passkeys(target, monkeypatch) as go:
        ann = (await go.sign_up("ann"))["access_token"]
        bob = (await go.sign_up("bob"))["access_token"]
        device = Device(Es256)
        info = (await add(go, ann, device)).json
        asked = await go.ok("PasskeySignIn.options", {"password": PASSWORD}, ann)
        # A challenge of ann does not register a key for bob.
        assert (await go.call("PasskeySignIn.add", Device(Es256).register(asked["challenge"]), bob)).status == 403
        assert (await add(go, bob, device)).status == 409
        assert await go.status("PasskeySignIn.remove", token=bob, id=info["id"]) == 404
        assert await go.ok("PasskeySignIn.all", token=bob) == []
        key = (await go.ok("SignIn.create_key", {"password": PASSWORD, "name": "k"}, ann))["key"]
        assert await go.status("PasskeySignIn.all", token=key) == 403
        await go.ok("PasskeySignIn.remove", token=ann, id=info["id"])
        assert (await enter(go, device)).status == 403


def test_passkeys_need_their_origins():
    from vector2 import StartupError

    for options in ({}, {"origins": ("https://other.example",)}):
        with pytest.raises(StartupError, match="passkeys"):
            Login(passkeys=RP, **options)
    with pytest.raises(StartupError, match="passkeys"):
        Login(passkeys=RP, origins=("https://evil" + RP,))


async def test_two_step_needs_its_key(tmp_path, monkeypatch):
    from vector2 import StartupError

    monkeypatch.chdir(tmp_path)
    app = App(SignIn, config={"database": {"kind": "sqlite", "name": "x.db"}}, provide=[Login(totp=True)])
    with pytest.raises(StartupError, match="login.data"):
        async with TestApp(app):
            pass


async def test_a_reset_link_works_once(target, monkeypatch):
    async with world(target, monkeypatch) as go:
        name = f"ann-{go.tenant}@example.com"
        first = await go.ok("SignIn.sign_up", {"username": name, "password": PASSWORD,
                                                "invite": f"invite-{go.tenant}"})
        await go.sign_up("bob")
        accounts = go.accounts
        assert await accounts.request_reset(f"nobody-{go.tenant}@example.com") is None
        assert await accounts.request_reset(f"bob-{go.tenant}") is None  # no mail address
        older = await accounts.request_reset(name)
        link = await accounts.request_reset(name.upper())
        assert link.mail == name and link.token != older.token
        with pytest.raises(Forbidden):
            await accounts.reset_password("x" * 43, NEW)
        found = await asyncio.gather(*(accounts.reset_password(link.token, NEW) for _ in range(3)),
                                     return_exceptions=True)
        assert sum(each is None for each in found) == 1, found
        for spent in (link.token, older.token):
            with pytest.raises(Forbidden):
                await accounts.reset_password(spent, "a third long password")
        assert await go.status("SignIn.refresh", {"refresh_token": first["refresh_token"]}) == 403
        body = {"username": name, "password": NEW}
        assert await go.status("SignIn.log_in", body) == 200
        late = await accounts.request_reset(name)
        accounts._clock = lambda: time.time() + 3600
        with pytest.raises(Forbidden):
            await accounts.reset_password(late.token, "a third long password")
        accounts._clock = time.time
        assert [await accounts.request_reset(name) is None for _ in range(4)] == [False, False, False, True]


class Outbox(Mailer):
    def __init__(self):
        self.sent = []

    async def send(self, message, *, after=0):
        self.sent.append(message)
        return "1"


async def test_forgot_password_by_mail(database):
    from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE

    async with open_db(Config({"database": database}).database) as db:
        for sql in (KEYS_TABLE, *JOB_DDL):
            await db._run(sql, [])
        await db.create_tables(*MODELS)
    outbox = Outbox()
    app = App(SignIn, PasswordReset, config={"database": database},
              provide=[Login(sign_up=True, tenant="acme"), outbox, ResetPage("https://shop.example.com/reset")])
    async with TestApp(app) as go:
        account = {"username": "ann@example.com", "password": PASSWORD}
        assert (await go.call("SignIn.sign_up", data=account)).status == 200
        answers = []
        for name in ("ann@example.com", "nobody@example.com"):
            reply = await go.call("PasswordReset.forgot", data={"username": name})
            answers.append((reply.status, reply.body))
            assert outbox.sent == []  # nothing happens during the request
        assert answers[0] == answers[1] and answers[0][0] in (200, 204)
        assert await go.run_due_jobs() == 2
        (mail,) = outbox.sent
        assert mail.to == ["ann@example.com"]
        token = mail.text.split("#token=")[1].split()[0]
        reply = await go.call("PasswordReset.reset", data={"token": token, "password": NEW})
        assert reply.status in (200, 204)
        assert (await go.call("SignIn.log_in", data=account | {"password": NEW})).status == 200


async def test_the_reset_mail_is_queued_by_the_real_mailer(database):
    from vector2.data.migrate.catalog import JOB_DDL, KEYS_TABLE
    from vector2.jobs.store import JobStore
    from vector2.mail.outbox import MailOutbox

    settings = Config({"database": database}).database
    async with open_db(settings) as db:
        for sql in (KEYS_TABLE, *JOB_DDL):
            await db._run(sql, [])
        await db.create_tables(*MODELS)
    config = {"database": database, "password_reset": {"url": "https://shop.example.com/reset"},
              "mail": {"host": "127.0.0.1", "port": 1025, "tls": "none", "sender": "noreply@example.com"}}
    app = App(SignIn, PasswordReset, MailOutbox, config=config, provide=[Login(sign_up=True, tenant="acme")])
    async with TestApp(app) as go:
        account = {"username": "ann@example.com", "password": PASSWORD}
        assert (await go.call("SignIn.sign_up", data=account)).status == 200
        reply = await go.call("PasswordReset.forgot", data={"username": "ann@example.com"})
        assert reply.status in (200, 204)
        assert await go.run_due_jobs(max_jobs=1) == 1
        async with open_db(settings) as db:
            names = [job["name"] for job in await JobStore(db).list()]
        assert "MailOutbox.deliver" in names, names
