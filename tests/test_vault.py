"""Encrypted secrets, and keeping them out of logs and answers."""

import asyncio
import copy
import io
import logging
import os
import pickle
import signal
import stat
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from urllib.parse import quote

import pytest

from vector2 import App, Secret, StartupError, _native, command, query, settings, unit
from vector2.cli.main import main
from vector2.config.secret import hide, redact
from vector2.config.vault import Vault

VECTOR = str(Path(sys.executable).with_name("vector"))
VALUE = "s3cr3t/value+with ümlaut"


# The encryption


def test_only_the_same_key_and_place_open_a_value():
    key, other = bytes(_native.new_key()), bytes(_native.new_key())
    assert len(key) == 32 and key != other
    sealed = bytes(_native.seal(key, VALUE, "dev/shop.key"))
    assert _native.unseal(key, sealed, "dev/shop.key") == VALUE
    assert VALUE.encode() not in sealed
    assert bytes(_native.seal(key, VALUE, "dev/shop.key")) != sealed  # a new nonce each time
    for wrong in (
        (other, sealed, "dev/shop.key"),
        (key, sealed, "release/shop.key"),
        (key, sealed[:5], "dev/shop.key"),
        (key, b"", "dev/shop.key"),
        (key[:16], sealed, "dev/shop.key"),
        *((key, sealed[:i] + bytes([sealed[i] ^ 1]) + sealed[i + 1 :], "dev/shop.key") for i in range(len(sealed))),
    ):
        with pytest.raises(ValueError):
            _native.unseal(*wrong)


# The type


def test_a_secret_does_not_show_itself():
    secret = Secret(VALUE)
    assert secret.reveal() == VALUE
    for text in (str(secret), repr(secret), f"{secret}", "%s" % secret, repr([secret]), repr({1: secret})):
        assert VALUE not in text and "<REDACTED>" in text
    assert secret == Secret(VALUE) and secret != Secret("x") and secret != VALUE
    assert copy.deepcopy(secret) is secret and copy.copy(secret) is secret
    with pytest.raises(TypeError, match="cannot be written to a file"):
        pickle.dumps(secret)
    with pytest.raises(TypeError):
        hash(secret)


@dataclass
class Login:
    name: str
    password: Secret


@unit(path="/")
class Users:
    @command(public=True)
    async def login(self, login: Login) -> bool:
        assert "hunter22" not in repr(login)
        return login.password.reveal() == "hunter22"

    @command(public=True)
    async def echo(self, login: Login) -> Login:
        return login


async def test_a_password_in_a_body(tls, caplog):
    async with App(Users).serve(**tls.files) as server:
        body = '{"name": "ana", "password": "hunter22"}'
        answer = await server_post(tls, server, "/login", body)
        assert answer == (200, b"true")
        status, text = await server_post(tls, server, "/echo", body)
        assert status == 500 and b"hunter22" not in text
        status, text = await server_post(tls, server, "/login", '{"name": "ana", "password": 12345678}')
        assert status == 400 and b"12345678" not in text
    assert "hunter22" not in caplog.text


async def server_post(tls, server, path, body):
    url, headers = f"https://localhost:{server.port}{path}", [("content-type", "application/json")]
    done = await asyncio.to_thread(_native.call, "POST", url, headers, body.encode(), tls.cert, 10)
    return done[0], done[2]


def test_a_secret_cannot_be_in_an_address():
    @unit
    class Bad:
        @query(public=True)
        async def find(self, token: Secret) -> str: ...

    with pytest.raises(StartupError, match=r"Bad.find\(token\) is a Secret. Addresses end up in logs"):
        App(Bad)


# Logs


@pytest.fixture
def log():
    """A logger as an app would have it, and what it wrote."""
    out = io.StringIO()
    handler = logging.StreamHandler(out)
    handler.setFormatter(logging.Formatter("%(message)s"))
    logger = logging.getLogger("test_vault")
    logger.addHandler(handler)
    logger.propagate = False
    yield logger, out
    logger.removeHandler(handler)


def test_logs_do_not_show_it(log):
    logger, out = log
    value = "p/w+very long one"
    hide(value)
    hide("p/w+very")  # a part of the other
    logger.warning("plain %s", value)
    logger.warning(f"joined {value}")
    logger.warning("in an address https://u:%s@db", quote(value, safe=""))
    logger.warning("%(key)s", {"key": value})
    logger.warning("nothing to hide %d", 5)
    try:
        raise OSError(f"cannot log in with {value}")
    except OSError:
        logger.exception("failed")
    text = out.getvalue()
    assert value not in text and quote(value, safe="") not in text and "long one" not in text
    assert text.count("<REDACTED>") == 5
    assert "nothing to hide 5" in text
    assert "failed\nTraceback" in text and "OSError: cannot log in with <REDACTED>" in text


def test_very_short_values_do_not_damage_logs():
    hide("ab")
    assert redact("about") == "about"


# The vault and its commands


APP = """\
import sys
from vector2 import App, Secret, query, settings, unit

@settings("shop")
class ShopSettings:
    api_key: Secret
    page: int = 20
    spare: Secret | None = None

@unit
class Shop:
    settings: ShopSettings

    @query(public=True)
    async def length(self) -> int:
        print("key is", self.settings.api_key, self.settings, file=sys.stderr, flush=True)
        return len(self.settings.api_key.reveal())

    @query(public=True)
    async def fail(self) -> int:
        raise RuntimeError("bad key " + self.settings.api_key.reveal())

app = App(Shop)
"""


@pytest.fixture
def folder(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(sys, "path", list(sys.path))
    monkeypatch.setattr(sys, "modules", dict(sys.modules))
    for name in ("VECTOR_FLAVOR", "VECTOR_KEY_FILE"):
        monkeypatch.setenv(name, "")  # so that it is put back afterwards
        monkeypatch.delenv(name)
    (tmp_path / "app.py").write_text(APP)
    (tmp_path / "vector.toml").write_text("[server]\nport = 0\n")
    return tmp_path


@pytest.fixture
def vector(folder, capsys, monkeypatch):
    """Runs a command: exit code, output, errors."""

    def run(*args, text=""):
        sys.modules.pop("app", None)
        monkeypatch.setattr(sys, "stdin", io.StringIO(text))
        code = main(list(args))
        return code, *capsys.readouterr()

    return run


def test_set_list_and_remove(folder, vector):
    code, _, err = vector("secrets", "set", "shop.api_key", text=VALUE)
    assert code == 1 and "the key for dev is missing" in err and "vector secrets init" in err
    assert vector("secrets", "init")[0] == 0
    key = folder / ".vector/keys/dev.key"
    if os.name == "posix":  # Windows has no POSIX mode bits
        assert stat.S_IMODE(key.stat().st_mode) == 0o600
    assert (folder / ".vector/.gitignore").read_text() == "*\n"
    code, out, err = vector("secrets", "set", "shop.api_key", text=VALUE + "\n")
    assert code == 0 and VALUE not in out + err
    text = (folder / "secrets.toml").read_text()
    assert "shop.api_key" in text and VALUE not in text and "belongs into Git" in text
    assert Vault(folder, "dev").get("shop.api_key") == VALUE
    assert vector("secrets", "list") == (0, "shop.api_key\n", "")
    assert vector("secrets", "list", "--flavor", "release") == (0, "", "")
    assert vector("secrets", "remove", "shop.api_key")[0] == 0
    assert vector("secrets", "remove", "shop.api_key")[0] == 1
    assert vector("secrets", "list") == (0, "", "")


@pytest.mark.skipif(os.name != "posix", reason="links need no extra rights on POSIX only")
def test_a_planted_link_next_to_the_vault_is_not_followed(folder, vector, tmp_path_factory):
    victim = tmp_path_factory.mktemp("outside") / "victim.txt"
    victim.write_text("keep me\n")
    (folder / ".secrets.toml.new").symlink_to(victim)
    assert vector("secrets", "init")[0] == 0
    assert vector("secrets", "set", "shop.api_key", text=VALUE + "\n")[0] == 0
    assert victim.read_text() == "keep me\n"
    vault = folder / "secrets.toml"
    assert not vault.is_symlink() and "shop.api_key" in vault.read_text()


def test_mistakes_change_nothing(folder, vector):
    vector("secrets", "init")
    vector("secrets", "set", "shop.api_key", text=VALUE)
    before = (folder / "secrets.toml").read_bytes(), (folder / ".vector/keys/dev.key").read_bytes()
    for args, text, message in (
        (("set", "api_key"), "x", "as section.field"),
        (("set", 'shop.a"b'), "x", "as section.field"),
        (("set", "shop.api_key"), "\n", "the value is empty"),
        (("init",), "", "exists already"),
    ):
        code, _, err = vector("secrets", *args, text=text)
        assert code == 1 and message in err, err
    assert before == (
        (folder / "secrets.toml").read_bytes(),
        (folder / ".vector/keys/dev.key").read_bytes(),
    )
    (folder / ".vector/keys/dev.key").unlink()
    code, _, err = vector("secrets", "init")
    assert code == 1 and "a new key cannot open them" in err


def test_flavors_do_not_share_a_key(folder, vector):
    for flavor in ("dev", "release"):
        vector("secrets", "init", "--flavor", flavor)
        vector("secrets", "set", "shop.api_key", "--flavor", flavor, text=f"value of {flavor}")
    for flavor in ("dev", "release"):
        assert Vault(folder, flavor).get("shop.api_key") == f"value of {flavor}"
    # A value that was copied to another flavor does not open, even with the same key.
    (folder / ".vector/keys/release.key").write_bytes((folder / ".vector/keys/dev.key").read_bytes())
    text = (folder / "secrets.toml").read_text()
    (folder / "secrets.toml").write_text(text.split("[release]")[0].replace("[dev]", "[release]"))
    with pytest.raises(StartupError, match="cannot open shop.api_key for release"):
        Vault(folder, "release").get("shop.api_key")


def test_a_new_key(folder, vector, monkeypatch):
    vector("secrets", "init")
    for name in ("shop.api_key", "shop.spare"):
        vector("secrets", "set", name, text=name)
    old = (folder / ".vector/keys/dev.key").read_text()
    assert vector("secrets", "rekey")[0] == 0
    assert (folder / ".vector/keys/dev.key").read_text() != old
    assert [p.name for p in (folder / ".vector/keys").iterdir()] == ["dev.key"]
    vault = Vault(folder, "dev")
    assert [vault.get(name) for name in vault.names()] == ["shop.api_key", "shop.spare"]
    (folder / "old.key").write_text(old)
    monkeypatch.setenv("VECTOR_KEY_FILE", str(folder / "old.key"))
    with pytest.raises(StartupError, match="cannot open"):
        Vault(folder, "dev").get("shop.api_key")


def test_commands_need_the_name_but_not_the_key(folder, vector):
    code, _, err = vector("check")
    assert code == 1 and "ShopSettings needs the secret shop.api_key" in err
    assert "vector secrets set shop.api_key --flavor dev" in err
    vector("secrets", "init")
    vector("secrets", "set", "shop.api_key", text=VALUE)
    (folder / ".vector/keys/dev.key").unlink()
    assert vector("check")[:2] == (0, "ok\n")
    code, out, _ = vector("config", "show")
    assert code == 0 and "shop.api_key = <REDACTED>  (secrets.toml)" in out
    assert "shop.spare = null  (default)" in out


def test_check_finds_missing_and_unused_secrets(folder, vector):
    for flavor, name in (("dev", "shop.api_key"), ("dev", "shop.api_kye"), ("release", "shop.spare")):
        if not (folder / f".vector/keys/{flavor}.key").exists():
            vector("secrets", "init", "--flavor", flavor)
        vector("secrets", "set", name, "--flavor", flavor, text=VALUE)
    code, out, _ = vector("check")
    assert code == 1
    assert "nothing uses the secret shop.api_kye of dev" in out
    assert "needs the secret shop.api_key" in out and "--flavor release" in out


def test_a_secret_in_the_open_is_refused(folder, vector):
    (folder / "vector.toml").write_text('[shop]\napi_key = "in the open"\n')
    code, out, err = vector("check")
    assert code == 1 and "vector.toml:2: SEC002" in out
    assert "in the open" not in out + err

    with pytest.raises(StartupError, match="Pay.key has a secret in the code"):

        @settings("pay")
        class Pay:
            key: Secret = Secret("in the code")


def test_a_damaged_file(folder, vector):
    vector("secrets", "init")
    for text, message in (
        ("[dev", "secrets.toml: "),
        ("dev = 1", "is damaged"),
        ("[dev]\nx = 1", "is damaged"),
    ):
        (folder / "secrets.toml").write_text(text)
        code, _, err = vector("secrets", "list")
        assert code == 1 and message in err and "Traceback" not in err
    for value in ("v1:%%%", "v9:aaaa", "v1:", "plain"):
        (folder / "secrets.toml").write_text(f'[dev]\n"shop.api_key" = "{value}"\n')
        with pytest.raises(StartupError, match="cannot open shop.api_key for dev"):
            Vault(folder, "dev").get("shop.api_key")
    (folder / "secrets.toml").write_text("")
    vector("secrets", "set", "shop.api_key", text=VALUE)  # a well-formed value, so the key is what fails
    (folder / ".vector/keys/dev.key").write_text("vector-key-1:AAAA")
    with pytest.raises(StartupError, match="is not a key of Vector2API"):
        Vault(folder, "dev").get("shop.api_key")


async def test_a_server_with_its_key_file(folder, vector, tls):
    """All it prints: no secret in normal output, logs or tracebacks."""
    vector("secrets", "init", "--flavor", "release")
    vector("secrets", "set", "shop.api_key", "--flavor", "release", text=VALUE)
    (folder / ".vector/keys/release.key").rename(folder / "mounted.key")
    (folder / "vector.toml").write_text(
        f'[server]\nport = 0\ncert = "{tls.cert}"\nkey = "{tls.key}"\n'
    )
    env = {**os.environ, "VECTOR_KEY_FILE": str(folder / "mounted.key")}
    process = await asyncio.create_subprocess_exec(
        *(VECTOR, "run"),
        env=env,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.STDOUT,
    )
    try:
        async with asyncio.timeout(20):
            line = (await process.stdout.readline()).decode()
            # The line that says which host serves, and why.
            assert line.startswith("vector run: the Python host serves"), line
            line = (await process.stdout.readline()).decode()
            assert line.startswith("listening on"), line
            base = line.split()[2]
            get = lambda path: asyncio.to_thread(
                _native.call, "GET", base + path, [], b"", tls.cert, 10
            )
            assert (await get("/shop/length"))[2] == str(len(VALUE)).encode()
            failed = await get("/shop/fail")
            assert failed[0] == 500 and b"s3cr3t" not in failed[2]
            process.send_signal(signal.SIGTERM)
            text = (await process.stdout.read()).decode()
            assert await process.wait() == 0
    finally:
        if process.returncode is None:
            process.kill()
    assert "key is <REDACTED> ShopSettings(api_key=<REDACTED>, page=20" in text
    assert "RuntimeError: bad key <REDACTED>" in text
    assert "s3cr3t" not in text


def test_a_crash_at_the_start_hides_it_too(folder, vector):
    vector("secrets", "init")
    vector("secrets", "set", "shop.api_key", text=VALUE)
    source = APP + "\nraise RuntimeError('cannot use ' + app._graph.providers[0].source.api_key.reveal())\n"
    (folder / "app.py").write_text(source)
    done = subprocess.run([sys.executable, "app.py"], capture_output=True, text=True, timeout=30)
    assert done.returncode == 1
    assert "RuntimeError: cannot use <REDACTED>" in done.stderr and "s3cr3t" not in done.stderr
