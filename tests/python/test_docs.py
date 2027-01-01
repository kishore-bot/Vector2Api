"""Runs the examples of docs/*.md, so the pages stay true to the engine.

Every fenced `toml` block must parse. A `python` block with `app = App(` is a complete
example: it is written to a folder, with the `toml` block just before it (or a
TCP-only config), imported, and served on a free port. A `http` block right
after it lists the calls to make, one per line:

    METHOD /path [JSON BODY] -> STATUS [EXPECTED JSON]

Other `python` blocks are only parsed. Text and shell blocks are not checked.
"""

import ast
import asyncio
import http.client
import importlib.util
import json
import re
import ssl
import subprocess
import sys
import tomllib
from pathlib import Path

import pytest
from conftest import make_tables

DOCS = Path(__file__).resolve().parents[2] / "docs"
FENCE = re.compile(r"^```(\w*)\n(.*?)^```", re.M | re.S)
CALL = re.compile(r"^(GET|POST|PUT|PATCH|DELETE|QUERY) (\S+)(?: (\{.*\}))? -> (\d{3})(?: (.*))?$")
TCP_ONLY = "[server]\nhttp_tcp = true\n"


def with_tcp(text):
    """Adds `http_tcp = true`, so this client can reach the server over TCP."""
    if re.search(r"^http_tcp\s*=", text, re.M):
        return text
    if re.search(r"^\[server\]\s*$", text, re.M):
        return re.sub(r"^\[server\]\s*$", "[server]\nhttp_tcp = true", text, count=1, flags=re.M)
    return text + "\n" + TCP_ONLY


def examples():
    found = []
    for page in sorted(DOCS.glob("*.md")):
        # test_login_guide.py, test_oauth.py, test_jobs_guide.py and test_guide_rag.py run these as
        # written: they need `vector2 migrate` first.
        if page.name in ("login.md", "oidc.md", "oauth.md", "jobs.md", "rag.md"):
            continue
        blocks = list(FENCE.finditer(page.read_text(encoding="utf-8")))
        for index, block in enumerate(blocks):
            kind, body = block.group(1), block.group(2)
            if kind == "toml":
                tomllib.loads(body)
            elif kind == "python":
                if sys.version_info >= (3, 15) or not re.search(r"^lazy ", body, re.M):
                    ast.parse(body)
                if not re.search(r"^app = App\(", body, re.M):
                    continue
                before = blocks[index - 1] if index else None
                toml = before.group(2) if before and before.group(1) == "toml" else ""
                after = blocks[index + 1] if index + 1 < len(blocks) else None
                calls = after.group(2) if after and after.group(1) == "http" else ""
                found.append(pytest.param(page.name, body, toml, calls, id=f"{page.stem}-{index}"))
    return found


def session_key(folder):
    """The secret of `[session]`, stored as the page says."""
    for words, text in ((["init"], None), (["set", "session.key"], "k" * 32)):
        run = [sys.executable, "-m", "vector2", "secrets", *words, "--flavor", "dev"]
        subprocess.run(run, cwd=folder, input=text, text=True, check=True, capture_output=True, timeout=60)


TLS = ssl.create_default_context()
TLS.check_hostname = False
TLS.verify_mode = ssl.CERT_NONE


def send(port, method, path, body):
    """One request over TLS. The dev certificate is self-signed."""
    conn = http.client.HTTPSConnection("127.0.0.1", port, context=TLS, timeout=10)
    try:
        headers = {"content-type": "application/json"} if body is not None else {}
        conn.request(method, path, body, headers)
        reply = conn.getresponse()
        return reply.status, reply.read().decode()
    finally:
        conn.close()


async def call_all(app, calls):
    async with app.serve(port=0) as server:
        for line in calls.splitlines():
            found = CALL.match(line.strip())
            if not found:
                continue
            method, path, body, status, expected = found.groups()
            got_status, got_body = await asyncio.to_thread(send, server.port, method, path, body)
            assert got_status == int(status), (line, got_status, got_body)
            if expected:
                assert json.loads(got_body) == json.loads(expected), (line, got_body)


@pytest.mark.parametrize("page, code, toml, calls", examples())
def test_example(page, code, toml, calls, tmp_path, monkeypatch):
    # The examples run in dev: it makes its own certificate and accepts fixed tokens.
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    (tmp_path / "vector.toml").write_text(with_tcp(toml), encoding="utf-8")
    if "[session]" in toml:
        session_key(tmp_path)
    (tmp_path / "app.py").write_text(code, encoding="utf-8")
    spec = importlib.util.spec_from_file_location("docs_example", tmp_path / "app.py")

    def imported():
        module = importlib.util.module_from_spec(spec)
        # As an import does it: the engine looks for providers in the loaded modules.
        monkeypatch.setitem(sys.modules, "docs_example", module)
        spec.loader.exec_module(module)
        return module.app

    factory = asyncio.SelectorEventLoop if sys.platform == "win32" else None
    # A SQLite file of an example lies beside it, and its tables are made first.
    monkeypatch.chdir(tmp_path)
    if 'kind = "sqlite"' in toml:
        asyncio.run(make_tables(imported(), tmp_path), loop_factory=factory)
    asyncio.run(call_all(imported(), calls), loop_factory=factory)
