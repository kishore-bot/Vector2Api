"""One code and one refresh token, sent many times at the same moment to a live
server, are taken once: on SQLite, and on PostgreSQL when VECTOR2_TEST_DB_CONFIG
holds its `[db]` lines. Needs what `test_login_doors.py` needs."""

import os
from concurrent.futures import ThreadPoolExecutor

import pytest

from test_login_doors import Doors, database, turn_on  # noqa: F401 - `database` is a fixture
from test_login_two_apps import PASSWORD

pytest.importorskip("vector2.login")


def at_once(send) -> list:
    with ThreadPoolExecutor(8) as threads:
        return list(threads.map(lambda _: send(), range(8)))


def test_a_code_and_a_refresh_token_work_once_when_sent_together(tmp_path, database):
    with Doors(tmp_path, database) as app:
        account = {"username": f"race-{os.urandom(6).hex()}", "password": PASSWORD}
        status, first = app.post("/auth/sign-up", body=account)
        assert status == 200, first
        recovery = turn_on(app, first["access_token"])
        answers = at_once(lambda: app.post("/auth/login", body=account | {"code": recovery[0]}))
        assert [status for status, _ in answers].count(200) == 1, answers
        token = {"refresh_token": first["refresh_token"]}
        answers = at_once(lambda: app.post("/auth/refresh", body=token))
        assert [status for status, _ in answers].count(200) <= 1, answers
        # Nothing but refusals: no answer of the server's own failure.
        assert all(status < 500 or status == 503 for status, _ in answers), answers
