"""A new passkey with two-step login on, over HTTPS and SQLite: the code is asked,
and the challenge that it gives is stored and taken by `POST /auth/passkeys`.
Needs `sqlite`, `login`, openssl, curl and bash."""

import base64
import hashlib
import hmac
import json
import os
import struct
import time

import pytest

from test_login_guide import wait_for
from test_login_rotate import cli
from test_login_two_apps import PASSWORD, Pair, call, start

pytest.importorskip("vector2.login")


class TwoStep(Pair):
    """The login app of the pair alone, with two-step login and passkeys."""

    def __init__(self, folder):
        def change(text):
            origin = f"https://localhost:{self.login_port}"
            return text.replace("[login]\n", f'[login]\ntotp = true\npasskeys = "localhost"\norigins = ["{origin}"]\n')

        super().__init__(folder, change)

    def __enter__(self):
        cli(self.login, "secrets", "init")
        cli(self.login, "secrets", "set", "login.data", stdin=base64.b64encode(os.urandom(32)).decode())
        server, log = start(self.login, self.login_port)
        self.servers.append(server)
        wait_for(self.login_port, server, log)
        return self

    def post(self, path, token=None, body=None):
        return call("POST", f"https://localhost:{self.login_port}{path}", token, body)


def app_code(secret: str) -> str:
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    mac = hmac.new(key, struct.pack(">q", int(time.time()) // 30), hashlib.sha1).digest()
    at = mac[-1] & 0x0F
    return f"{(struct.unpack('>I', mac[at:at + 4])[0] & 0x7FFFFFFF) % 1_000_000:06}"


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


def device(challenge: str, origin: str) -> dict:
    """What a browser sends for a new passkey with attestation "none": nothing is signed."""
    client = json.dumps({"type": "webauthn.create", "challenge": challenge, "origin": origin})
    key = bytes.fromhex("a4010103272006215820") + bytes([7]) * 32  # COSE, Ed25519
    data = hashlib.sha256(b"localhost").digest() + bytes([0x45, 0, 0, 0, 0]) + bytes(16)
    data += bytes([0, 16]) + bytes([7]) * 16 + key
    attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x58" + bytes([len(data)]) + data
    return {"name": "phone", "client_data": b64(client.encode()), "attestation": b64(attestation)}


def test_a_new_passkey_asks_for_the_code(tmp_path):
    with TwoStep(tmp_path) as app:
        token = app.sign_up()
        plain = {"password": PASSWORD}
        status, early = app.post("/auth/passkeys/options", token, plain)
        assert status == 200, early
        status, new = app.post("/auth/totp", token, plain)
        assert status == 200, new
        status, codes = app.post("/auth/totp/confirm", token, {"code": app_code(new["secret"])})
        assert status == 200, codes
        origin = f"https://localhost:{app.login_port}"

        # Given before two-step was on: it does not count any more.
        assert app.post("/auth/passkeys", token, device(early["challenge"], origin))[0] == 403
        status, body = app.post("/auth/passkeys/options", token, plain)
        assert status == 403 and "`code`" in body["error"]["message"], body
        assert app.post("/auth/passkeys/options", token, {**plain, "code": "000000x"})[0] == 403

        with_code = {**plain, "code": codes[0]}
        status, asked = app.post("/auth/passkeys/options", token, with_code)
        assert status == 200, asked
        assert app.post("/auth/passkeys/options", token, with_code)[0] == 403, "the code again"
        status, made = app.post("/auth/passkeys", token, device(asked["challenge"], origin))
        assert status == 200 and made["name"] == "phone", made
