"""`vector2 login rotate-key` against a running server with two workers, and an
app with `oidc` beside it. Needs `sqlite`, `login`, `oidc`, openssl, curl and bash."""

import base64
import json
import os
import subprocess
import sys
import time

import pytest

from test_login_guide import wait_for
from test_login_two_apps import PASSWORD, Pair, call

pytest.importorskip("vector2.login")


def cli(folder, *words, stdin=None, fails=False) -> str:
    ran = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=folder, input=stdin,
                         capture_output=True, text=True, timeout=120)
    assert (ran.returncode != 0) == fails, (words, ran.stdout, ran.stderr)
    return ran.stdout + ran.stderr


class Workers(Pair):
    """The same pair, with keys in the vault and two workers in the login app."""

    def __enter__(self):
        data = base64.b64encode(os.urandom(32)).decode()
        # SEC 1, as `openssl genpkey -outform DER` of OpenSSL 3 (Debian, Ubuntu) writes it. The
        # keys that `rotate-key` makes are PKCS#8, so both forms run here.
        key = subprocess.run("openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 | "
                             "openssl ec -outform DER 2>/dev/null | base64 -w0",
                             shell=True, capture_output=True, text=True, check=True).stdout
        cli(self.login, "secrets", "init")
        cli(self.login, "secrets", "set", "login.key", stdin=key)
        cli(self.login, "secrets", "set", "login.data", stdin=data)
        cli(self.login, "db", "generate")
        cli(self.login, "migrate")
        self.secrets = (key.strip(), data)
        for folder, port, word in ((self.login, self.login_port, ["run", "--flavor", "dev"]),
                                   (self.trust, self.trust_port, ["dev"])):
            log = folder / "server.log"
            with log.open("w") as out:
                server = subprocess.Popen([sys.executable, "-m", "vector2", *word, "--port", str(port)], cwd=folder,
                                          stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
            self.servers.append(server)
            wait_for(port, server, log)
        return self

    def log_in(self) -> str:
        url = f"https://localhost:{self.login_port}/auth/login"
        status, body = call("POST", url, body={"username": "ann", "password": PASSWORD})
        assert status == 200, body
        return body["access_token"]

    def kids(self) -> set[str]:
        status, body = call("GET", f"https://localhost:{self.login_port}/.well-known/jwks.json")
        assert status == 200 and all("d" not in key for key in body["keys"]), body
        return {key["kid"] for key in body["keys"]}

    def at_every_worker(self, token: str) -> set[int]:
        """Each call is a new connection, so both workers are asked."""
        url = f"https://localhost:{self.login_port}/auth/me"
        return {call("GET", url, token)[0] for _ in range(16)}


def kid(token: str) -> str:
    head = token.split(".")[0]
    return json.loads(base64.urlsafe_b64decode(head + "=" * (-len(head) % 4)))["kid"]


def test_the_key_changes_without_a_stop(tmp_path):
    two = lambda text: text.replace("[server]\n", "[server]\nworkers = 2\n")
    often = lambda text: text.replace("[oidc]\n", "[oidc]\nrefresh_interval = 3\n")
    with Workers(tmp_path, change_login=two, change_trust=often) as pair:
        pair.sign_up()
        old = pair.log_in()
        assert pair.kids() == {kid(old)} and pair.mine(old)[0] == 200
        assert "(HTTP/3, HTTP/2 and HTTP/1.1, 2 workers)" in (pair.login / "server.log").read_text()

        started = time.monotonic()
        # Four at the same moment: one adds a key, the others are told why not.
        rotate = [sys.executable, "-m", "vector2", "login", "rotate-key", "--in", "20s"]
        at_once = [subprocess.Popen(rotate, cwd=pair.login, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                    text=True) for _ in range(4)]
        ran = [(one, *one.communicate(timeout=120)) for one in at_once]
        won = [out + err for one, out, err in ran if one.returncode == 0]
        lost = [out + err for one, out, err in ran if one.returncode != 0]
        assert len(won) == 1 and "signs in 20 seconds" in won[0], ran
        assert all("waiting already" in text or "at the same moment" in text for text in lost), lost
        assert not any(secret in text for text in won + lost for secret in pair.secrets)

        # Both workers publish the new key before it signs.
        time.sleep(8)
        published = [pair.kids() for _ in range(16)]
        assert all(len(found) == 2 and kid(old) in found for found in published), published
        between = pair.log_in()
        assert kid(between) == kid(old)

        time.sleep(max(0.0, started + 23 - time.monotonic()))
        new = {pair.log_in() for _ in range(8)}
        assert {kid(token) for token in new} == {found for found in published[0] if found != kid(old)}
        for token in (old, between, *list(new)[:2]):
            assert pair.at_every_worker(token) == {200}
            # The other app had the key before the first token of it came.
            assert pair.mine(token)[0] == 200, (pair.trust / "server.log").read_text()

        # A leaked key: every older token stops.
        said = cli(pair.login, "login", "rotate-key", "--now")
        assert "signs now" in said, said
        time.sleep(7)
        for token in (old, between, *list(new)[:2]):
            assert pair.at_every_worker(token) == {401}
        last = pair.log_in()
        assert pair.kids() == {kid(last)} and pair.at_every_worker(last) == {200}

        log = (pair.login / "server.log").read_text()
        assert not any(secret in log for secret in pair.secrets)
