"""The website login of `oidc` against a provider on this computer that does NOT
spend its codes, the worst case: one answer of the provider, sent many times at
once, signs in once in a process; an ID token that was made for another login, app
or issuer signs nobody in. Needs `oidc`, openssl and bash."""

import base64
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
import ssl
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import pytest

from test_dev_reload import dev
from test_login_rotate import cli

if not (Path(importlib.util.find_spec("vector2").origin).parent / "oidc" / "module.toml").is_file():
    pytest.skip("the module oidc is not installed", allow_module_level=True)

APP = """from vector2 import App, query, unit


@unit(path="/")
class Up:
    @query(public=True)
    async def up(self) -> bool:
        return True


app = App(Up)
"""
TLS = ssl.create_default_context()
TLS.check_hostname, TLS.verify_mode = False, ssl.CERT_NONE


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).decode().rstrip("=")


class Provider(http.server.ThreadingHTTPServer):
    """What it puts into the next ID token is `claims`; `calls` counts the codes."""

    def __init__(self, folder: Path):
        super().__init__(("127.0.0.1", 0), Answers)
        self.url = f"http://127.0.0.1:{self.server_port}"
        self.key = folder / "idp.pem"
        subprocess.run(["openssl", "genrsa", "-out", self.key, "2048"], check=True, capture_output=True)
        modulus = subprocess.run(["openssl", "rsa", "-in", self.key, "-noout", "-modulus"],
                                 check=True, capture_output=True, text=True).stdout.strip().split("=")[1]
        self.jwk = {"kty": "RSA", "kid": "one", "alg": "RS256", "n": b64(bytes.fromhex(modulus)), "e": "AQAB"}
        self.claims: dict = {}
        self.calls = 0
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def token(self) -> str:
        now = int(time.time())
        claims = {"iss": self.url, "aud": "web", "sub": "ann", "iat": now, "exp": now + 300} | self.claims
        text = ".".join(b64(json.dumps(part).encode()) for part in ({"alg": "RS256", "kid": "one"}, claims))
        signed = subprocess.run(["openssl", "dgst", "-sha256", "-sign", self.key], input=text.encode(),
                                check=True, capture_output=True).stdout
        return f"{text}.{b64(signed)}"


class Answers(http.server.BaseHTTPRequestHandler):
    def send(self, value: dict):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        url = self.server.url
        if self.path == "/.well-known/openid-configuration":
            self.send({"issuer": url, "authorization_endpoint": f"{url}/authorize", "token_endpoint": f"{url}/token",
                       "jwks_uri": f"{url}/keys"})
        else:
            self.send({"keys": [self.server.jwk]})

    def do_POST(self):
        self.rfile.read(int(self.headers["content-length"]))
        self.server.calls += 1
        self.send({"id_token": self.server.token(), "token_type": "Bearer", "access_token": "x"})

    def log_message(self, *args):
        pass


def get(port: int, path: str, cookie: str = "") -> tuple[int, dict]:
    wire = http.client.HTTPSConnection("127.0.0.1", port, context=TLS, timeout=20)
    try:
        wire.request("GET", path, headers={"cookie": cookie} if cookie else {})
        answer = wire.getresponse()
        answer.read()
        found: dict = {}
        for name, value in answer.getheaders():
            # Two cookies are two headers.
            name = name.lower()
            found[name] = f"{found[name]}\n{value}" if name in found else value
        return answer.status, found
    finally:
        wire.close()


def begin(port: int, provider: Provider) -> tuple[str, str]:
    """A login as a browser starts it: the callback path and the cookie."""
    until = time.monotonic() + 20
    while (answer := get(port, "/auth/oidc/login?return_to=/home"))[0] == 503:
        assert time.monotonic() < until, "the keys did not load"
        time.sleep(0.2)
    status, headers = answer
    assert status in (302, 303), answer
    asked = parse_qs(urlsplit(headers["location"]).query)
    provider.claims = {"nonce": asked["nonce"][0]}
    return f"/auth/oidc/callback?code=abc&state={asked['state'][0]}", headers["set-cookie"].split(";")[0]


def signed_in(answer: tuple[int, dict]) -> bool:
    cookies = answer[1].get("set-cookie", "").split("\n")
    return any(one.startswith("__Host-access=") and not one.startswith("__Host-access=;") for one in cookies)


def app_in(folder: Path, provider: Provider, key: str) -> Path:
    folder.mkdir()
    (folder / "app.py").write_text(APP)
    (folder / "vector.toml").write_text(
        f'[server]\nhttp_tcp = true\n[modules]\nuse = ["oidc"]\n[oidc]\nissuer = "{provider.url}"\n'
        'client_id = "web"\nredirect_uri = "https://app.example/auth/oidc/callback"\ntenant = "main"\n')
    cli(folder, "secrets", "init")
    for name, value in (("oidc.cookie_key", key), ("oidc.client_secret", "s" * 32)):
        cli(folder, "secrets", "set", name, stdin=value)
    return folder


def test_one_answer_of_the_provider_signs_in_once_and_only_its_own_token(tmp_path):
    provider = Provider(tmp_path)
    key = hashlib.sha256(os.urandom(32)).hexdigest()
    try:
        with dev(app_in(tmp_path / "one", provider, key)) as one, dev(app_in(tmp_path / "two", provider, key)) as two:
            first, second = urlsplit(one.url).port, urlsplit(two.url).port
            path, cookie = begin(first, provider)
            # The state of this login with the cookie of another browser.
            other = begin(first, provider)[1]
            assert get(first, path, other)[0] == 400 and get(first, path)[0] == 400 and provider.calls == 0

            path, cookie = begin(first, provider)
            with ThreadPoolExecutor(8) as threads:
                answers = list(threads.map(lambda _: get(first, path, cookie), range(8)))
            assert sum(map(signed_in, answers)) == 1 and provider.calls == 1, (answers, provider.calls)
            assert not signed_in(get(first, path, cookie)) and provider.calls == 1

            # Another process knows nothing of it: here only the code of a provider that
            # spends it, and PKCE, stop a second sign in.
            assert signed_in(get(second, path, cookie)) and provider.calls == 2

            for wrong in ({"nonce": "of another login"}, {"aud": "another app"}, {"iss": "http://127.0.0.1:1"},
                          {"exp": int(time.time()) - 600}, {"aud": ["web", "another"]}):
                path, cookie = begin(first, provider)
                provider.claims |= wrong
                answer = get(first, path, cookie)
                assert answer[0] == 401 and not signed_in(answer), (wrong, answer)
    finally:
        provider.shutdown()
