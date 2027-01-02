"""Runs the examples of docs/mail.md against an SMTP server on this computer: the app
as written, the test of the page, and the relay with TLS and a password."""

import contextlib
import importlib.util
import os
import re
import shutil
import socketserver
import ssl
import subprocess
import sys
import threading
from pathlib import Path

import pytest

pytest.importorskip("vector2.mail")
pytest.importorskip("vector2.testing")

ROOT = Path(__file__).resolve().parents[2]
PAGE = (ROOT / "docs" / "mail.md").read_text(encoding="utf-8")
SEND = "/invites/send?email=bob@example.com&number=7"


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def changed(text: str, old: str, new: str) -> str:
    assert old in text, old
    return text.replace(old, new)


class Relay:
    """What the server took, and how it answers the recipient and the end of the data."""

    def __init__(self):
        self.commands: list[str] = []
        self.mails: list[str] = []
        self.recipient = b"250 ok"
        self.end = b"250 queued"
        self.tls: ssl.SSLContext | None = None


@contextlib.contextmanager
def relay():
    seen = Relay()

    class Handler(socketserver.BaseRequestHandler):
        def handle(self):
            link, lines = self.request, self.request.makefile("rb")

            def say(text: bytes):
                link.sendall(text + b"\r\n")

            say(b"220 test relay")
            while line := lines.readline().decode().rstrip("\r\n"):
                seen.commands.append(line)
                verb = line.split(" ")[0].upper()
                if verb == "EHLO":
                    say(b"250-test\r\n250-STARTTLS\r\n250 AUTH PLAIN")
                elif verb == "STARTTLS":
                    say(b"220 go")
                    link = seen.tls.wrap_socket(link, server_side=True)
                    lines = link.makefile("rb")
                elif verb == "AUTH":
                    say(b"235 ok")
                elif verb == "MAIL":
                    say(b"250 ok")
                elif verb == "RCPT":
                    say(seen.recipient)
                elif verb == "DATA":
                    say(b"354 go on")
                    data = []
                    while (part := lines.readline()) not in (b".\r\n", b""):
                        data.append(part.decode())
                    seen.mails.append("".join(data))
                    if seen.end is None:
                        return
                    say(seen.end)
                elif verb == "QUIT":
                    say(b"221 bye")
                    return

    server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield seen, server.server_address[1]
    finally:
        server.shutdown()
        server.server_close()


def app_of_the_page(folder: Path, monkeypatch, config: str, code: str = ""):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(folder)
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(code or blocks("python")[0], encoding="utf-8")
    spec = importlib.util.spec_from_file_location("guide_mail_app", folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, "guide_mail_app", module)
    spec.loader.exec_module(module)
    return module.app


async def test_the_app_sends_and_names_the_faults(tmp_path, monkeypatch, serving):
    with relay() as (seen, port):
        config = changed(blocks("toml")[0], "port = 1025", f"port = {port}")
        app = app_of_the_page(tmp_path, monkeypatch, config)
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            path = blocks("http")[0].split("\n")[0].removeprefix("POST ")
            assert path == SEND
            assert (await client.call("POST", SEND)).status == 401
            first = await client.call("POST", SEND, headers=ann)
            assert first.status == 200 and first.json["id"].endswith("@example.com>"), first.text
            again = await client.call("POST", SEND, headers=ann)
            assert again.json == first.json and len(seen.mails) == 2  # the same id, sent twice
            assert "Subject: Invitation 7" in seen.mails[0] and "invite.txt" in seen.mails[0]
            bad = await client.call("POST", "/invites/send?email=bob&number=7", headers=ann)
            assert (bad.status, bad.error) == (422, "E_VALIDATION"), bad.text
            for recipient, end, status, code, name in [
                (b"550 no", b"250 ok", 422, "E_VALIDATION", "relay_refused:"),
                (b"450 later", b"250 ok", 503, "E_UNAVAILABLE", "relay_unavailable:"),
                (b"250 ok", None, 502, "E_UNCERTAIN", "relay_unknown:"),
            ]:
                seen.recipient, seen.end = recipient, end
                reply = await client.call("POST", SEND, headers=ann)
                assert (reply.status, reply.error) == (status, code), reply.text
                assert reply.json["error"]["message"].startswith(name), reply.text


async def test_how_large_an_attachment_can_be(tmp_path, monkeypatch, serving):
    """The page says 28672 bytes: what fits in a message of 40960 bytes."""
    with relay() as (_, port):
        monkeypatch.setenv("VECTOR_FLAVOR", "dev")
        config = changed(blocks("toml")[0], "port = 1025", f"port = {port}")
        code = changed(blocks("python")[0], 'b"Friday at 8"', 'b"x" * number')
        app = app_of_the_page(tmp_path, monkeypatch, config, code)
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            path = "/invites/send?email=bob@example.com&number="
            assert (await client.call("POST", path + "28672", headers=ann)).status == 200
            over = await client.call("POST", path + "28673", headers=ann)
            assert (over.status, over.error) == (422, "E_VALIDATION"), over.text


def test_the_test_of_the_page_keeps_the_mail(tmp_path):
    config = changed(blocks("toml")[0], 'use = ["mail"]', 'use = ["mail", "testing"]')
    (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
    (tmp_path / "app.py").write_text(blocks("python")[0], encoding="utf-8")
    (tmp_path / "test_app.py").write_text(blocks("python")[1], encoding="utf-8")
    done = subprocess.run([sys.executable, "-c", "import asyncio, test_app; asyncio.run(test_app.test_invite(), loop_factory=asyncio.SelectorEventLoop)"],
                          cwd=tmp_path, capture_output=True, text=True, timeout=60,
                          env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (done.stdout, done.stderr)


def certificates(folder: Path) -> ssl.SSLContext:
    """A CA of this test and a certificate for 127.0.0.1."""
    (folder / "leaf.ext").write_text("subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n")
    for words in (
        "req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 2 -subj /CN=test-ca",
        "req -newkey rsa:2048 -nodes -keyout leaf.key -out leaf.csr -subj /CN=relay",
        "x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 2 -extfile leaf.ext",
    ):
        subprocess.run(["openssl", *words.split()], cwd=folder, check=True, capture_output=True)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(folder / "leaf.pem", folder / "leaf.key")
    return context


@pytest.mark.skipif(not shutil.which("openssl"), reason="needs openssl")
async def test_the_real_relay_with_the_password_from_the_vault(tmp_path, monkeypatch, serving):
    env = {**os.environ, "VECTOR_FLAVOR": "dev"}
    local = blocks("toml")[0]
    real = changed(blocks("toml")[1], 'host = "smtp.example.com"', f'host = "127.0.0.1"\nca_file = "{tmp_path.as_posix()}/ca.pem"')
    with relay() as (seen, port):
        seen.tls = certificates(tmp_path)
        config = local.split("[mail]")[0] + real + f"port = {port}\n"
        (tmp_path / "vector.toml").write_text(config, encoding="utf-8")
        for words, value in ((["init"], ""), (["set", "mail.password"], "not-a-real-password")):
            done = subprocess.run([sys.executable, "-m", "vector2", "secrets", *words, "--flavor", "dev"],
                                  cwd=tmp_path, input=value, capture_output=True, text=True, timeout=60, env=env)
            assert done.returncode == 0, (words, done.stderr)
        app = app_of_the_page(tmp_path, monkeypatch, config)
        async with serving(app) as (client, _):
            reply = await client.call("POST", SEND, headers=client.bearer("ann-token"))
            assert reply.status == 200, reply.text
        assert "STARTTLS" in seen.commands and any(one.startswith("AUTH PLAIN ") for one in seen.commands)
        assert len(seen.mails) == 1


def test_the_settings_of_the_page_are_those_of_the_module():
    code = (ROOT / "modules/connect/mail/src/settings.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'"(\w+)"', code.split("const KNOWN")[1].split("];")[0]))
    table = PAGE.split("| `[mail]` |")[1].split("\n\n")[0]
    first = [row.split("|")[1] for row in table.splitlines() if row.startswith("| `")]
    assert {name for cell in first for name in re.findall(r"`(\w+)`", cell)} == known
