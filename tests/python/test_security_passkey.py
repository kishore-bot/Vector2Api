"""The challenge of a new passkey is for one user, one use, one purpose and one
website: sent many times at once it is taken once, and a challenge of a login, of
another user or from another page is refused. On SQLite, and on PostgreSQL when
VECTOR2_TEST_DB_CONFIG holds its `[db]` lines. Needs what `test_login_doors.py`
needs."""

import base64
import json
import os

import pytest

from test_login_doors import Doors, database  # noqa: F401 - `database` is a fixture
from test_login_passkey import b64, device
from test_login_two_apps import PASSWORD
from test_security_login import at_once

pytest.importorskip("vector2.login")


class Keys(Doors):
    def __init__(self, folder, database):
        super().__init__(folder, database)
        config = self.login / "vector.toml"
        origin = f'passkeys = "localhost"\norigins = ["https://localhost:{self.login_port}"]\n'
        config.write_text(config.read_text(encoding="utf-8").replace("[login]\n", "[login]\n" + origin), encoding="utf-8")


def account(app) -> str:
    who = {"username": f"key-{os.urandom(6).hex()}", "password": PASSWORD}
    status, body = app.post("/auth/sign-up", body=who)
    assert status == 200, body
    return body["access_token"]


def asked(app, token) -> str:
    status, body = app.post("/auth/passkeys/options", token, {"password": PASSWORD})
    assert status == 200, body
    return body["challenge"]


def as_get(sent: dict) -> dict:
    client = json.loads(base64.urlsafe_b64decode(sent["client_data"] + "=="))
    return sent | {"client_data": b64(json.dumps(client | {"type": "webauthn.get"}).encode())}


def test_a_challenge_is_taken_once_and_only_for_what_it_was_given(tmp_path, database):
    with Keys(tmp_path, database) as app:
        origin = f"https://localhost:{app.login_port}"
        ann, bob = account(app), account(app)

        status, login = app.post("/auth/passkeys/login/options")
        assert status == 200, login
        assert app.post("/auth/passkeys", ann, device(login["challenge"], origin))[0] == 403, "of a login"
        assert app.post("/auth/passkeys", bob, device(asked(app, ann), origin))[0] == 403, "of another user"
        other = device(asked(app, ann), "https://localhost.evil.example")
        assert app.post("/auth/passkeys", ann, other)[0] == 403, "another page"
        assert app.post("/auth/passkeys", ann, as_get(device(asked(app, ann), origin)))[0] == 403, "another act"

        sent = device(asked(app, ann), origin)
        answers = at_once(lambda: app.post("/auth/passkeys", ann, sent))
        statuses = sorted(status for status, _ in answers)
        assert statuses.count(200) == 1 and all(status in (200, 403, 429, 503) for status in statuses), answers
        assert app.post("/auth/passkeys", ann, sent)[0] == 403, "again"
