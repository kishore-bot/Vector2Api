"""The two apps of docs/oidc.md, as written: one signs in with `login`, the other
takes its tokens with `oidc` by `issuer` and `audience` alone, over HTTPS with
an authority of its own. Needs `sqlite`, `login`, `oidc`, openssl, curl and bash."""

import base64
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from test_login_guide import blocks, free_port, wait_for

pytest.importorskip("vector2.login")
if not shutil.which("openssl"):
    pytest.skip("needs openssl", allow_module_level=True)

PAGE = (Path(__file__).resolve().parents[2] / "docs" / "oidc.md").read_text(encoding="utf-8")
PASSWORD = "correct horse battery"


def start(folder: Path, port: int) -> tuple[subprocess.Popen, Path]:
    log = folder / "server.log"
    with log.open("w") as out:
        server = subprocess.Popen(
            [sys.executable, "-m", "vector2", "dev", "--port", str(port)],
            cwd=folder, stdout=out, stderr=subprocess.STDOUT, start_new_session=True,
        )
    return server, log


def call(method: str, url: str, token: str | None = None, body: dict | None = None) -> tuple[int, dict | list | None]:
    command = ["curl", "-sk", "--retry", "0", "-X", method, "-w", "\n%{http_code}", url]
    if token:
        command += ["-H", f"authorization: Bearer {token}"]
    if body is not None:
        command += ["-H", "content-type: application/json", "-d", json.dumps(body)]
    out = subprocess.run(command, capture_output=True, text=True, timeout=30).stdout
    text, _, status = out.rpartition("\n")
    return int(status), json.loads(text) if text else None


class Pair:
    """The login app and one app that trusts it, from the blocks of the page."""

    def __init__(self, folder: Path, change_login=lambda text: text, change_trust=lambda text: text):
        self.login_port, self.trust_port = free_port(), free_port()
        tomls = [
            text.replace("8443", str(self.login_port)).replace("8444", str(self.trust_port))
            for text in blocks("toml", PAGE)[:2]
        ]
        self.login = folder / "login"
        self.trust = folder / "trust"
        self.login.mkdir()
        self.trust.mkdir()
        subprocess.run(["bash", "-c", "set -eu\n" + blocks("sh", PAGE)[1]], cwd=self.login, check=True,
                       capture_output=True, timeout=60)
        shutil.copytree(self.login / "certs", self.trust / "certs")
        (self.login / "vector.toml").write_text(change_login(tomls[0]), encoding="utf-8")
        (self.trust / "vector.toml").write_text(change_trust(tomls[1]), encoding="utf-8")
        (self.login / "app.py").write_text(
            "from vector2 import App, query, unit\n\n\n@unit\nclass Nothing:\n    @query(public=True)\n"
            "    async def up(self) -> bool:\n        return True\n\n\napp = App(Nothing)\n", encoding="utf-8")
        (self.trust / "app.py").write_text(blocks("python", PAGE)[0], encoding="utf-8")
        self.servers = []

    def __enter__(self):
        for folder, port in ((self.login, self.login_port), (self.trust, self.trust_port)):
            server, log = start(folder, port)
            self.servers.append(server)
            wait_for(port, server, log)
        return self

    def __exit__(self, *_):
        for server in self.servers:
            os.killpg(server.pid, 15)
            server.wait(timeout=30)

    def sign_up(self) -> str:
        url = f"https://localhost:{self.login_port}/auth/sign-up"
        status, body = call("POST", url, body={"username": "ann", "password": PASSWORD})
        assert status == 200, (status, body, (self.login / "server.log").read_text()[-2000:])
        return body["access_token"]

    def mine(self, token: str | None) -> tuple[int, object]:
        return call("GET", f"https://localhost:{self.trust_port}/orders/mine", token)


def changed_claims(token: str, **claims) -> str:
    head, body, signature = token.split(".")
    found = json.loads(base64.urlsafe_b64decode(body + "=" * (-len(body) % 4)))
    packed = base64.urlsafe_b64encode(json.dumps({**found, **claims}).encode()).decode().rstrip("=")
    return f"{head}.{packed}.{signature}"


def test_a_token_of_the_login_app_works_at_the_other_app(tmp_path):
    with Pair(tmp_path) as pair:
        token = pair.sign_up()
        status, body = pair.mine(token)
        assert status == 200, (status, body, (pair.trust / "server.log").read_text())
        assert body[0] == "acme" and len(body[1]) > 8
        for name in ("jwks.json", "oauth-authorization-server"):
            url = f"https://localhost:{pair.login_port}/.well-known/{name}"
            head = subprocess.run(["curl", "-sk", "-D", "-", "-o", os.devnull, url], capture_output=True,
                                  text=True, timeout=30).stdout.lower()
            assert " 200" in head and "cache-control: public, max-age=300" in head, head
        assert pair.mine(None)[0] == 401
        assert pair.mine("not.a.token")[0] == 401
        assert pair.mine(changed_claims(token, tenant="other"))[0] == 401
        assert pair.mine(changed_claims(token, permissions=["orders:read", "admin"]))[0] == 401


def test_a_token_for_another_audience_is_refused(tmp_path):
    with Pair(tmp_path, change_trust=lambda t: t.replace('"shop-api"', '"other-api"')) as pair:
        assert pair.mine(pair.sign_up())[0] == 401


def test_a_token_without_the_permission_is_refused(tmp_path):
    with Pair(tmp_path, change_login=lambda t: t.replace('["orders:read"]', '["else"]')) as pair:
        assert pair.mine(pair.sign_up())[0] == 403


def test_without_published_keys_nothing_is_let_in(tmp_path):
    with Pair(tmp_path, change_login=lambda t: t.replace("[login]\n", "[login]\npublish = false\n")) as pair:
        token = pair.sign_up()
        for name in ("jwks.json", "oauth-authorization-server"):
            assert call("GET", f"https://localhost:{pair.login_port}/.well-known/{name}")[0] == 404
        assert pair.mine(token)[0] in (401, 503)
