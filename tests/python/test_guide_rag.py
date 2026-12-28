"""Runs the example of docs/rag.md: its vector.toml, `vector2 migrate` and its app, with
a database of its own and a model on this computer. Needs PostgreSQL with pgvector."""

import importlib.util
import os
import re
import subprocess
import sys
from pathlib import Path

import pytest
from conftest import own_database

pytest.importorskip("vector2.rag")
# The fixtures set this when the server has pgvector.
if not os.environ.get("VECTOR2_TEST_RAG_DB"):
    pytest.skip("VECTOR2_TEST_RAG_DB is not set", allow_module_level=True)

ROOT = Path(__file__).resolve().parents[2]
PAGE = (ROOT / "docs" / "rag.md").read_text(encoding="utf-8")
KETTLE = {"name": "kettle", "text": "Clean the kettle with vinegar and water.", "version": 1}
QUESTION = {"question": "How do I clean the kettle?"}

_spec = importlib.util.spec_from_file_location("rag_provider", ROOT / "tests/ai/rag/provider.py")
_provider = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_provider)


def blocks(language: str) -> list[str]:
    return re.findall(rf"^```{language}\n(.*?)^```", PAGE, re.M | re.S)


def changed(text: str, old: str, new: str) -> str:
    assert old in text, old
    return text.replace(old, new)


def app_of_the_page(folder: Path, monkeypatch, base: str, name: str, *changes):
    _, lines = own_database(name)
    config = blocks("toml")[0]
    database = config[config.index("[db]\n"):config.index("[ai]\n")]
    config = changed(config, database, f"[db]\n{lines}\n")
    assert config.count("http://127.0.0.1:9000/v1") == 2
    config = config.replace("http://127.0.0.1:9000/v1", base)
    for old, new in changes:
        config = changed(config, old, new)
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(folder)
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(blocks("python")[0], encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, capture_output=True, text=True,
                          timeout=60, env={**os.environ, "VECTOR_FLAVOR": "dev"})
    assert done.returncode == 0, (done.stdout, done.stderr)
    spec = importlib.util.spec_from_file_location(name, folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, name, module)
    spec.loader.exec_module(module)
    return module.app


async def test_the_example_answers_with_its_source(tmp_path, monkeypatch, serving):
    with _provider.provider() as (seen, base):
        app = app_of_the_page(tmp_path, monkeypatch, base, "guide_rag")
        async with serving(app) as (client, _):
            ann, eve = client.bearer("ann-token"), client.bearer("eve-token")
            stored = await client.call("POST", "/manuals/upload", KETTLE, ann)
            assert stored.status == 200 and stored.json == "stored", stored.text
            assert (await client.call("POST", "/manuals/upload", KETTLE, ann)).json == "unchanged"
            reply = await client.call("POST", "/manuals/ask", QUESTION, ann)
            assert reply.status == 200, reply.text
            assert reply.json["found"] is True and reply.json["text"] == seen.reply, reply.text
            (source,) = reply.json["sources"]
            assert sorted(source) == ["dated", "document", "index", "source", "version"]
            assert (source["document"], source["source"]) == ("kettle", "manuals")
            found = await client.call("GET", "/manuals/search?question=clean+the+kettle", headers=ann)
            assert found.status == 200 and found.json[0]["source"]["document"] == "kettle", found.text

            chats = len(seen.chats)
            other = await client.call("POST", "/manuals/ask", QUESTION, eve)
            assert other.json["found"] is False and other.json["sources"] == [] and len(seen.chats) == chats, other.text
            refused = await client.call("POST", "/manuals/upload", KETTLE, eve)
            assert refused.status == 403
            other_text = {**KETTLE, "text": "Another text."}
            conflict = await client.call("POST", "/manuals/upload", other_text, ann)
            assert (conflict.status, conflict.error) == (409, "E_CONFLICT"), conflict.text
            empty = await client.call("POST", "/manuals/upload", {**KETTLE, "name": "x", "text": ""}, ann)
            assert (empty.status, empty.error) == (422, "E_VALIDATION"), empty.text
            assert (await client.call("POST", "/manuals/ask", QUESTION)).status == 401


async def test_the_default_tokens_stop_the_second_question(tmp_path, monkeypatch, serving):
    with _provider.provider() as (_, base):
        app = app_of_the_page(tmp_path, monkeypatch, base, "guide_rag_tokens",
                              ("tokens = 200000", "tokens = 32768"))
        async with serving(app) as (client, _):
            ann = client.bearer("ann-token")
            assert (await client.call("POST", "/manuals/upload", KETTLE, ann)).status == 200
            assert (await client.call("POST", "/manuals/ask", QUESTION, ann)).status == 200
            second = await client.call("POST", "/manuals/ask", QUESTION, ann)
            assert (second.status, second.error) == (429, "E_RATE_LIMIT"), second.text


def test_the_settings_of_the_page_are_those_of_the_module():
    code = (ROOT / "modules/ai/rag/src/settings.rs").read_text(encoding="utf-8")
    known = set(re.findall(r'"(\w+)"', code.split("const KEYS")[1].split("];")[0]))
    table = PAGE.split("## Settings of `[rag]`")[1].split("## Who may call")[0]
    first = [row.split("|")[1] for row in table.splitlines() if row.startswith("| `")]
    assert {name for cell in first for name in re.findall(r"`(\w+)`", cell)} == known
