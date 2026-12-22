"""Real HTTPS discovery and JWKS, with signed access tokens over HTTP/3."""

import asyncio
import base64
import json
import logging
import ssl
import subprocess
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory

import pytest

from vector2 import App, Caller, Db, Model, StartupError, key, query, unit
from vector2.config.settings import Config
from vector2.data.db import open_db

AUDIENCE = "vector-auth-test"
DENIAL = '{"error":{"code":"E_UNAUTHORIZED","message":"send one valid bearer token"}}'


def openssl(*args, data=None):
    result = subprocess.run(
        ["openssl", *args], input=data, capture_output=True, timeout=15,
    )
    if result.returncode:
        pytest.fail(f"openssl {args[0]} failed", pytrace=False)
    return result.stdout


def encode(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def segment(value):
    return encode(json.dumps(value, separators=(",", ":")).encode())


def p256_signature(der):
    """Convert OpenSSL's two DER integers into the fixed-width JOSE signature."""
    assert der[:2] == bytes((0x30, len(der) - 2))
    integers = []
    offset = 2
    for _ in range(2):
        tag, size = der[offset:offset + 2]
        assert tag == 2 and 1 <= size <= 33
        offset += 2
        integers.append(int.from_bytes(der[offset:offset + size]).to_bytes(32))
        offset += size
    assert offset == len(der)
    return b"".join(integers)


class SigningKey:
    def __init__(self, folder, kid, algorithm):
        self.path = folder / f"{kid}.pem"
        self.header = {"kid": kid, "alg": algorithm}
        if algorithm == "RS256":
            openssl("genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048",
                    "-pkeyopt", "rsa_keygen_pubexp:65537", "-out", self.path)
            modulus = openssl("rsa", "-in", self.path, "-noout", "-modulus").strip()
            n = bytes.fromhex(modulus.removeprefix(b"Modulus=").decode())
            public = {"kty": "RSA", "n": encode(n), "e": "AQAB"}
        else:
            openssl("genpkey", "-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256",
                    "-out", self.path)
            point = openssl("pkey", "-in", self.path, "-pubout", "-outform", "DER")[-65:]
            assert point[0] == 4
            public = {"kty": "EC", "crv": "P-256", "x": encode(point[1:33]), "y": encode(point[33:])}
        self.public = self.header | public | {"use": "sig"}

    def token(self, claims, **header):
        header = self.header | header
        content = f"{segment(header)}.{segment(claims)}"
        signature = openssl("dgst", "-sha256", "-sign", self.path, data=content.encode())
        if self.header["alg"] == "ES256":
            signature = p256_signature(signature)
        return f"{content}.{encode(signature)}"


@pytest.fixture(scope="session")
def auth_material(tmp_path_factory):
    with TemporaryDirectory(dir=tmp_path_factory.getbasetemp()) as directory:
        folder = Path(directory)
        ca, ca_key = folder / "ca.pem", folder / "ca-key.pem"
        options = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
        openssl("req", "-x509", *options, "-days", "2", "-subj", "/CN=Vector Test CA",
                "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "subjectKeyIdentifier=hash",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-keyout", ca_key, "-out", ca)
        contexts = {}
        for host, san in (("localhost", "DNS:localhost"), ("127.0.0.1", "IP:127.0.0.1")):
            cert, cert_key, csr = (folder / f"{host}.{extension}" for extension in
                                   ("crt", "key", "csr"))
            openssl("req", "-new", *options, "-subj", f"/CN={host}",
                    "-keyout", cert_key, "-out", csr)
            extensions = folder / "extensions"
            extensions.write_text(
                f"basicConstraints=critical,CA:FALSE\nsubjectAltName={san}\n"
                "authorityKeyIdentifier=keyid:always\nsubjectKeyIdentifier=hash\n"
                "extendedKeyUsage=serverAuth\n", encoding="ascii",
            )
            openssl("x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key, "-days", "2",
                    "-extfile", extensions, "-out", cert)
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(cert, cert_key)
            contexts[host] = context
        keys = [SigningKey(folder, kid, alg) for kid, alg in
                (("first", "RS256"), ("second", "RS256"), ("elliptic", "ES256"))]
        yield ca, contexts, keys


class HttpsServer(HTTPServer):
    def get_request(self):
        connection, address = super().get_request()
        try:
            connection.settimeout(1)
            return self.context.wrap_socket(connection, server_side=True), address
        except OSError:
            connection.close()
            raise


class Provider:
    def __init__(self, server, host, ca, keys):
        self.issuer = f"https://{host}:{server.server_port}"
        self.ca = ca
        self.rsa, self.rotated, self.ec = keys
        self.keys = [self.rsa.public, self.ec.public]
        self.jwks_uri = self.issuer + "/keys"
        self.discovery_uri = self.jwks_uri
        self.paths = []
        self.hosts = []
        self.offline = False
        self.redirect = False

    def config(self, *, discovery=False, **options):
        auth = dict(issuer=self.issuer, audience=AUDIENCE, algorithms=["RS256"],
                    ca=str(self.ca), clock_skew=0, refresh_interval=2, max_age=5)
        if not discovery:
            auth["jwks_uri"] = self.jwks_uri
        return {"auth": auth | options}

    def claims(self, **claims):
        now = int(time.time())
        return dict(iss=self.issuer, aud=AUDIENCE, exp=now + 60, nbf=now - 5,
                    tenant="blue", sub="alice") | claims

    def token(self, **claims):
        return self.rsa.token(self.claims(**claims))

    def get(self, path):
        self.paths.append((time.monotonic(), path))
        if path == "/.well-known/openid-configuration":
            return 200, {}, {"issuer": self.issuer, "jwks_uri": self.discovery_uri}
        if path == "/keys":
            if self.redirect:
                return 302, {"Location": self.issuer + "/followed"}, {}
            if self.offline:
                return 503, {}, {}
        return 200, {}, {"keys": self.keys}


@contextmanager
def serve_provider(auth_material, host):
    ca, contexts, keys = auth_material

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            issuer.hosts.append(self.headers["Host"])
            status, headers, body = issuer.get(self.path)
            payload = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_):
            pass

    with HttpsServer(("127.0.0.1", 0), Handler) as server:
        server.context = contexts[host]
        issuer = Provider(server, host, ca, keys)
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        thread.start()
        try:
            yield issuer
        finally:
            server.shutdown()
            thread.join(2)
            assert not thread.is_alive()


@pytest.fixture
def provider(auth_material):
    with serve_provider(auth_material, "localhost") as issuer:
        yield issuer


@pytest.fixture
def key_provider(auth_material):
    with serve_provider(auth_material, "127.0.0.1") as issuer:
        yield issuer


@unit(path="/")
class Identity:
    @query
    def who(self, caller: Caller) -> list[str]:
        return [caller.tenant, caller.user_id]

    @query(public=True)
    def health(self) -> str:
        return "ok"


async def request(tls, server, path="/who", token=None, authorization=None):
    """Keep test tokens in curl's stdin and give failures only the route and status."""
    headers = authorization or ([] if token is None else ["Bearer " + token])
    options = ["-H", "@-"] if headers else []
    process = await asyncio.create_subprocess_exec(
        *tls.curl(server.port, path, *options, "-w", "\n%{http_code}"),
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
    )
    wire = "".join("Authorization: " + value + "\n" for value in headers).encode()
    out, _ = await process.communicate(wire)
    if process.returncode:
        pytest.fail(f"HTTP/3 client failed on {path} ({process.returncode})", pytrace=False)
    body, _, status = out.decode().rpartition("\n")
    return int(status), body


def denied(reply, case):
    if reply != (401, DENIAL):
        pytest.fail(f"{case}: expected the uniform 401 response, got status {reply[0]}", pytrace=False)


async def test_reject_bad_tokens_and_return_verified_identity(provider, tls, caplog, capfd):
    caplog.set_level(logging.DEBUG, "vector2")
    claims = provider.claims()
    good = provider.rsa.token(claims)
    header, _, signature = good.split(".")
    changed = f"{header}.{segment(claims | {'tenant': 'green'})}.{signature}"
    bad = {
        "missing bearer": None,
        "malformed": "bad-token-auth-marker",
        "wrong key with known kid": provider.rotated.token(claims, kid="first"),
        "tampered signed payload": changed,
        "wrong issuer": provider.token(iss=provider.issuer + "/other"),
        "wrong audience": provider.token(aud=["somewhere", "else"]),
        "expired": provider.token(exp=int(time.time()) - 1),
        "early": provider.token(nbf=int(time.time()) + 60),
        "fractional exp": provider.token(exp=claims["exp"] + 0.1),
        "fractional nbf": provider.token(nbf=1.5),
        "boolean nbf": provider.token(nbf=True),
        "null nbf": provider.token(nbf=None),
        "text nbf": provider.token(nbf=str(claims["nbf"])),
        "negative nbf": provider.token(nbf=-1),
        "empty tenant": provider.token(tenant=""),
        "empty subject": provider.token(sub=""),
        "unconfigured asymmetric algorithm": provider.ec.token(claims),
        "unsigned": f"{segment({'alg': 'none', 'kid': 'first'})}.{segment(claims)}.",
        "symmetric": provider.rsa.token(claims, alg="HS256"),
        "header jku": provider.rsa.token(claims, jku=provider.issuer + "/token-keys"),
        "header jwk": provider.rsa.token(claims, jwk=provider.rsa.public),
        "header x5u": provider.rsa.token(claims, x5u=provider.issuer + "/token-cert"),
        "header x5c": provider.rsa.token(claims, x5c=["certificate"]),
        "header crit": provider.rsa.token(claims, crit=["extension"], extension="custom"),
        "oversized": provider.token(extra="x" * 8192),
    }
    for field in ("iss", "aud", "exp", "tenant", "sub"):
        omitted = {name: value for name, value in claims.items() if name != field}
        bad[f"missing {field}"] = provider.rsa.token(omitted)

    async with App(Identity, config=provider.config()).serve(**tls.files) as server:
        status, body = await request(tls, server, token=good)
        assert status == 200 and json.loads(body) == ["blue", "alice"]
        audience_list = provider.token(aud=["other", AUDIENCE])
        assert (await request(tls, server, token=audience_list))[0] == 200
        for case, value in bad.items():
            denied(await request(tls, server, token=value), case)
        denied(await request(tls, server, authorization=["Basic " + good]), "wrong scheme")
        denied(await request(tls, server, authorization=["Bearer " + good] * 2), "duplicate header")
        assert await request(tls, server, "/health", token=bad["malformed"]) == (200, '"ok"')
        assert (await request(tls, server, "/login"))[0] == 404

    assert {path for _, path in provider.paths} == {"/keys"}
    captured = capfd.readouterr()
    output = caplog.text + captured.out + captured.err
    if any(value and value in output for value in [good, audience_list, *bad.values()]):
        pytest.fail("authentication logged a bearer token", pytrace=False)


TENANT_CLAIM = "https://api.example.test/tenant"
USER_CLAIM = "https://api.example.test/user"
DIRECTORY_TENANT = "9e92c1c7-02d1-41cb-b594-a6f0310594a6"
DIRECTORY_USER = "b650bc8c-4a60-4c2f-96dc-a04bd33275de"


@pytest.mark.parametrize("issuer_path,options,claims,header,identity", [
    pytest.param(
        "/", {"tenant_claim": TENANT_CLAIM, "user_claim": USER_CLAIM},
        {"aud": [AUDIENCE, "https://id.example.test/userinfo"], "azp": "client",
         "sub": "auth0|user-42", "scope": "read:identity",
         TENANT_CLAIM: "blue", USER_CLAIM: "staff-42"},
        {"typ": "JWT", "extension": {"version": 1}}, ["blue", "staff-42"], id="auth0",
    ),
    pytest.param(
        "/oauth2/default", {"tenant_claim": "organization", "user_claim": "uid"},
        {"sub": "user@example.test", "ver": 1, "cid": "client", "uid": "okta-user",
         "scp": ["identity.read"], "organization": "blue"},
        {"typ": "JWT"}, ["blue", "okta-user"], id="okta",
    ),
    pytest.param(
        "", {"tenant_claim": "hd"},
        {"sub": "10769150350006150715113082367", "azp": "client", "hd": "example.test",
         "email": "user@example.test", "email_verified": True},
        {"typ": "JWT"}, ["example.test", "10769150350006150715113082367"], id="google-oidc-shape",
    ),
    pytest.param(
        f"/{DIRECTORY_TENANT}/v2.0", {"tenant_claim": "tid", "user_claim": "oid"},
        {"sub": "application-specific-subject", "ver": "2.0", "scp": "Identity.Read",
         "tid": DIRECTORY_TENANT, "oid": DIRECTORY_USER},
        {"typ": "JWT"}, [DIRECTORY_TENANT, DIRECTORY_USER], id="entra",
    ),
])
async def test_locally_signed_provider_claim_shapes(provider, tls, issuer_path, options,
                                                   claims, header, identity):
    now = int(time.time())
    payload = {"iss": provider.issuer + issuer_path, "aud": AUDIENCE,
               "iat": now - 5, "exp": now + 60} | claims
    if "tid" in claims:
        payload["nbf"] = now - 5
    config = provider.config(issuer=payload["iss"], **options)
    async with App(Identity, config=config).serve(**tls.files) as server:
        status, body = await request(tls, server, token=provider.rsa.token(payload, **header))
        assert status == 200 and json.loads(body) == identity


async def test_configured_claims_are_required_alongside_subject(provider, tls):
    config = provider.config(tenant_claim=TENANT_CLAIM, user_claim=USER_CLAIM)
    claims = provider.claims() | {TENANT_CLAIM: "green", USER_CLAIM: "bob"}
    async with App(Identity, config=config).serve(**tls.files) as server:
        status, body = await request(tls, server, token=provider.rsa.token(claims))
        assert status == 200 and json.loads(body) == ["green", "bob"]
        for field in (TENANT_CLAIM, USER_CLAIM, "sub"):
            omitted = claims.copy()
            del omitted[field]
            denied(await request(tls, server, token=provider.rsa.token(omitted)), f"omitted {field}")
            for value in (None, " ", 1):
                token = provider.rsa.token(claims | {field: value})
                denied(await request(tls, server, token=token), f"invalid {field}")


async def test_discovery_and_opt_in_es256(provider, tls):
    token = provider.ec.token(provider.claims(tenant="green", sub="bob"))
    config = provider.config(discovery=True, algorithms=["ES256"])
    async with App(Identity, config=config).serve(**tls.files) as server:
        status, body = await request(tls, server, token=token)
        assert status == 200 and json.loads(body) == ["green", "bob"]
        denied(await request(tls, server, token=provider.token()), "RSA disabled")
    assert [path for _, path in provider.paths][:2] == ["/.well-known/openid-configuration", "/keys"]


@pytest.mark.parametrize("discovery", [False, True], ids=["explicit", "discovery"])
@pytest.mark.parametrize("matches_tls_name", [True, False], ids=["valid-name", "wrong-name"])
async def test_cross_origin_jwks_target_and_certificate_name(provider, key_provider, tls,
                                                            discovery, matches_tls_name):
    # Only the separate endpoint has the signing key and a certificate for 127.0.0.1.
    provider.keys = []
    target = key_provider.issuer + "/issuer/keys?version=2"
    if not matches_tls_name:
        target = target.replace("127.0.0.1", "localhost", 1)
    provider.discovery_uri = target
    config = provider.config(discovery=discovery, refresh_interval=30, max_age=60)
    if not discovery:
        config["auth"]["jwks_uri"] = target

    if matches_tls_name:
        async with App(Identity, config=config).serve(**tls.files) as server:
            status, body = await request(tls, server, token=provider.token())
            assert status == 200 and json.loads(body) == ["blue", "alice"]
        assert [path for _, path in key_provider.paths] == ["/issuer/keys?version=2"]
        assert key_provider.hosts == [key_provider.issuer.removeprefix("https://")]
    else:
        with pytest.raises(StartupError):
            async with App(Identity, config=config).serve(**tls.files):
                pytest.fail("JWKS certificate with the wrong name accepted", pytrace=False)
        assert not key_provider.paths
    assert [path for _, path in provider.paths] == (["/.well-known/openid-configuration"] if discovery else [])


async def test_clock_skew_allows_early_tokens_but_never_extends_expiry(provider, tls):
    now = int(time.time())
    config = provider.config(clock_skew=30)
    ready = provider.token(nbf=now + 20)
    empty_window = provider.token(nbf=now + 20, exp=now + 20)
    expired = provider.token(exp=now)
    async with App(Identity, config=config).serve(**tls.files) as server:
        assert (await request(tls, server, authorization=["bearer " + ready]))[0] == 200
        denied(await request(tls, server, token=empty_window), "nbf must precede expiry")
        denied(await request(tls, server, token=expired), "clock skew must not extend expiry")


@pytest.mark.parametrize("case", ["http", "redirect", "untrusted-certificate"])
async def test_provider_rejects_unsafe_fetches(provider, tls, case):
    config = provider.config(discovery=case == "http")
    if case == "http":
        provider.discovery_uri = provider.jwks_uri.replace("https:", "http:", 1)
    elif case == "redirect":
        provider.redirect = True
    else:
        del config["auth"]["ca"]
    with pytest.raises(StartupError):
        async with App(Identity, config=config).serve(**tls.files):
            pytest.fail("an unsafe provider started", pytrace=False)
    expected = {
        "http": ["/.well-known/openid-configuration"],
        "redirect": ["/keys"],
        "untrusted-certificate": [],
    }
    assert [path for _, path in provider.paths] == expected[case]


async def test_key_rotation_and_bounds_on_refresh(provider, tls):
    # Set a long periodic interval so these fetches can only be unknown-kid refreshes.
    app = App(Identity, config=provider.config(refresh_interval=30, max_age=60))
    first, second = provider.token(), provider.rotated.token(provider.claims())
    misses = [
        provider.rsa.token(provider.claims(), kid=f"missing-{n}") for n in range(8)
    ]
    async with app.serve(**tls.files) as server:
        assert (await request(tls, server, token=first))[0] == 200
        provider.keys = [provider.rotated.public]
        denied(await request(tls, server, token=second), "key absent from the last set")
        async with asyncio.timeout(3):
            while len(provider.paths) < 2:
                await asyncio.sleep(0.01)
        replies = await asyncio.gather(*(request(tls, server, token=token) for token in misses))
        for reply in replies:
            denied(reply, "unknown kid during refresh")
        async with asyncio.timeout(3):
            while (await request(tls, server, token=second))[0] != 200:
                await asyncio.sleep(0.03)
        denied(await request(tls, server, token=first), "retired key")
        # Allow the refresh loop to observe the misses while still in the cooldown.
        await asyncio.sleep(0.35)
        refreshes = [stamp for stamp, path in provider.paths if path == "/keys"][1:]
        assert len(refreshes) == 1
        provider.keys = [provider.rsa.public]
        # A later rotation must work again before the 30-second periodic fetch.
        async with asyncio.timeout(13):
            while (await request(tls, server, token=first))[0] != 200:
                await asyncio.sleep(0.25)
        assert len(provider.paths) == 3
        assert provider.paths[-1][0] - refreshes[0] >= 9.95


async def test_provider_outage_expires_last_good_key_set(provider, tls):
    app = App(Identity, config=provider.config(refresh_interval=1, max_age=3))
    token = provider.token()
    async with app.serve(**tls.files) as server:
        assert (await request(tls, server, token=token))[0] == 200
        provider.offline = True
        async with asyncio.timeout(2.5):
            while len(provider.paths) < 2:
                await asyncio.sleep(0.02)
        assert (await request(tls, server, token=token))[0] == 200
        elapsed = time.monotonic() - provider.paths[0][0]
        async with asyncio.timeout(max(0, 3.8 - elapsed)):
            while True:
                reply = await request(tls, server, token=token)
                if reply[0] != 200:
                    denied(reply, "expired key cache")
                    break
                await asyncio.sleep(0.05)
        provider.offline = False
        async with asyncio.timeout(3):
            while (await request(tls, server, token=token))[0] != 200:
                await asyncio.sleep(0.05)


class AuthItem(Model):
    id: int = key()
    tenant: str
    name: str


@unit(path="/")
class AuthItems:
    db: Db

    page = query(AuthItem).where(AuthItem.tenant == Caller.tenant).page(10)

    @query
    async def cached(self) -> int:
        return len(await self.db.all(AuthItem, cache="30s"))


async def test_native_page_and_query_cache_use_the_verified_caller(provider, database, tls, monkeypatch):
    async with open_db(Config({"database": database}).database) as db:
        await db.create_tables(AuthItem)
        for tenant in ("blue", "green"):
            await db.add(AuthItem(tenant=tenant, name=tenant))
    reads = []
    original = Db._run

    async def count(db, sql, *args, **kwargs):
        if sql.startswith("SELECT") and ' FROM "' in sql:
            reads.append(sql)
        return await original(db, sql, *args, **kwargs)

    monkeypatch.setattr(Db, "_run", count)
    app = App(AuthItems, config=provider.config() | {"database": database})
    blue = provider.token()
    bob = provider.token(sub="bob")
    green = provider.token(tenant="green")
    async with app.serve(**tls.files) as server:
        for token, tenant in ((blue, "blue"), (green, "green")):
            status, body = await request(tls, server, "/page", token=token)
            assert status == 200
            assert [row["tenant"] for row in json.loads(body)["rows"]] == [tenant]
        denied(await request(tls, server, "/page"), "native route rejects absent bearer")
        for token, count_after in ((blue, 1), (blue, 1), (bob, 2), (bob, 2), (green, 3), (blue, 3)):
            assert await request(tls, server, "/cached", token=token) == (200, "2")
            assert len(reads) == count_after


async def test_fixed_tokens_are_dev_only(tls, provider, monkeypatch):
    tokens = {"dev-test-bearer": Caller("local", "developer")}
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    async with App(Identity, config={}, tokens=tokens).serve(**tls.files) as server:
        status, body = await request(tls, server, token="dev-test-bearer")
        assert status == 200 and json.loads(body) == ["local", "developer"]
    with pytest.raises(StartupError, match="fixed tokens"):
        App(Identity, config=provider.config(), tokens=tokens)
    for flavor in ("uat", "release"):
        monkeypatch.setenv("VECTOR_FLAVOR", flavor)
        with pytest.raises(StartupError, match="fixed tokens"):
            App(Identity, config={}, tokens=tokens)


def test_clock_skew_is_bounded(provider):
    App(Identity, config=provider.config(clock_skew=60))
    with pytest.raises(StartupError, match="clock_skew"):
        App(Identity, config=provider.config(clock_skew=61))


def test_dev_caller_also_requires_a_tenant():
    with pytest.raises(ValueError, match="tenant"):
        Caller("   ")


async def test_provider_response_framing_is_bounded():
    from vector2.config.oidc import _response

    async def read(wire):
        reader = asyncio.StreamReader()
        reader.feed_data(b"HTTP/1.1 200 OK\r\n" + wire)
        reader.feed_eof()
        return await _response(reader)

    chunked = b"Transfer-Encoding: chunked\r\n"
    assert await read(chunked + b"\r\n2\r\n{}\r\n0\r\n\r\n") == b"{}"
    assert await read(b"Connection: close\r\n\r\n{}") == b"{}"
    for wire in (chunked + b"Content-Length: 0\r\n\r\n",
                 chunked + b"\r\n40001\r\n",
                 b"Content-Length: 1\r\nContent-Length: 2\r\n\r\n{}",
                 b"Connection: close\r\n\r\n" + b"x" * 262145):
        with pytest.raises(ValueError):
            await read(wire)


@pytest.mark.parametrize("override", [
    {"issuer": "http://localhost"}, {"issuer": "https://user@localhost"},
    {"jwks_uri": "http://localhost/keys"}, {"audience": " "},
    {"algorithms": []}, {"algorithms": ["none"]}, {"algorithms": ["HS256"]},
    {"algorithms": ["RS256", "RS256"]}, {"refresh_interval": 0}, {"max_age": 2},
])
def test_unsafe_settings_fail_before_network_io(provider, override):
    with pytest.raises(StartupError):
        App(Identity, config=provider.config(**override))
    assert not provider.paths


@pytest.mark.parametrize("case", ["issuer", "oversize", "ambiguous", "too-many"])
async def test_refuse_invalid_provider_documents(provider, tls, case):
    if case == "issuer":
        provider.get = lambda _: (200, {}, {"issuer": "https://other.invalid",
                                           "jwks_uri": provider.jwks_uri})
    elif case == "oversize":
        provider.keys = [provider.rsa.public | {"padding": "x" * 262144}]
    elif case == "ambiguous":
        provider.keys = [provider.rsa.public] * 2
    else:
        provider.keys = [provider.rsa.public | {"kid": str(n)} for n in range(65)]
    with pytest.raises(StartupError):
        async with App(Identity, config=provider.config(discovery=case == "issuer")).serve(**tls.files):
            pytest.fail("invalid provider document accepted", pytrace=False)


async def test_token_expiry_is_checked_again_after_success(provider, tls):
    expiry = int(time.time()) + 2
    token = provider.token(exp=expiry)
    async with App(Identity, config=provider.config()).serve(**tls.files) as server:
        assert (await request(tls, server, token=token))[0] == 200
        await asyncio.sleep(max(0, expiry - time.time()) + 0.05)
        denied(await request(tls, server, token=token), "reused after expiration")
