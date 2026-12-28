"""RAG by words beside meaning (docs/rag.md): a product code that meaning alone misses, a
question that shares no word with its answer, no row of another tenant, and `found`.
Needs PostgreSQL with pgvector."""

import importlib.util
import os
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Literal

import pytest
from conftest import own_database

pytest.importorskip("vector2.rag")
if not os.environ.get("VECTOR2_TEST_RAG_DB"):
    pytest.skip("VECTOR2_TEST_RAG_DB is not set", allow_module_level=True)

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("rag_words_provider", ROOT / "tests/ai/rag/provider.py")
_provider = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_provider)

APP = '''
from dataclasses import dataclass
from typing import Literal

from vector2 import App, Caller, command, unit
from vector2.rag import Answer, Passage, Rag, rag


@dataclass
class Upload:
    name: str
    text: str


@dataclass
class Look:
    question: str
    by: Literal["both", "meaning", "words"] = "both"
    top_k: int = 1


@unit
class Manuals:
    docs: Rag

    @command(allow="w")
    async def upload(self, new: Upload) -> str:
        return (await self.docs.put(new.name, new.text, source="manuals", version=1)).state

    @command(allow="r")
    async def search(self, look: Look) -> list[Passage]:
        return await self.docs.search(look.question, by=look.by, top_k=look.top_k)

    @rag("manuals", instruct="Answer from the manuals.", min_score=0.9, allow="r")
    async def ask(self, question: str) -> Answer:
        """Answers."""


app = App(Manuals, tokens={
    "ann": Caller("shop", "ann", ("r", "w")),
    "eve": Caller("other", "eve", ("r", "w")),
})
'''

# Two chunks that share every filler word of the question, one that holds the code.
DOCS = {
    "kettle": "How do I clean the kettle filter?",
    "toaster": "How do I clean the toaster tray?",
    "code": "XR-200 needs descaling each month.",
    "parking": "Car parking is behind depot four.",
}
CODE_QUESTION = "How do I clean the XR-200?"
CAR_QUESTION = "Where can my automobile go?"


def settings(folder: Path, base: str, lines: str, more: str = "") -> None:
    """`lines`: those of `[db]`, of a database of its own."""
    (folder / "vector.toml").write_text(
        f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "postgres", "ai", "rag"]\n[db]\n{lines}\n'
        f'[ai]\nprovider = "openai"\nmodel = "fake"\nbase_url = "{base}"\nembedding_model = "fake-embed"\n'
        f'embedding_base_url = "{base}"\nrequests_per_minute = 10000\ntokens = 100000000\n'
        f'[rag]\nmodel = "fake-embed"\ndimensions = 256\nsources = ["manuals"]\n{more}', encoding="utf-8")
    (folder / "app.py").write_text(APP, encoding="utf-8")


def migrate(folder: Path) -> subprocess.CompletedProcess:
    return subprocess.run([sys.executable, "-m", "vector2", "migrate"], cwd=folder, capture_output=True, text=True,
                          timeout=90, env={**os.environ, "VECTOR_FLAVOR": "dev"})


def load(folder: Path, monkeypatch, name: str):
    monkeypatch.setenv("VECTOR_FLAVOR", "dev")
    monkeypatch.chdir(folder)
    spec = importlib.util.spec_from_file_location(name, folder / "app.py")
    module = importlib.util.module_from_spec(spec)
    monkeypatch.setitem(sys.modules, name, module)
    spec.loader.exec_module(module)
    return module.app


async def test_words_and_meaning_find_what_one_of_them_misses(tmp_path, monkeypatch, serving):
    with _provider.provider() as (seen, base):
        settings(tmp_path, base, own_database("rag_words")[1])
        done = migrate(tmp_path)
        assert done.returncode == 0, (done.stdout, done.stderr)
        async with serving(load(tmp_path, monkeypatch, "rag_words_app")) as (client, _):
            ann, eve = client.bearer("ann"), client.bearer("eve")
            for name, text in DOCS.items():
                stored = await client.call("POST", "/manuals/upload", {"name": name, "text": text}, ann)
                assert stored.json == "stored", stored.text

            async def search(question, by="both", top_k=1, who=ann):
                body = {"question": question, "by": by, "top_k": top_k}
                reply = await client.call("POST", "/manuals/search", body, who)
                assert reply.status == 200, reply.text
                return [(one["source"]["document"], one["found_by"], one["score"]) for one in reply.json]

            # Meaning alone takes a chunk of filler words; both take the code.
            assert (await search(CODE_QUESTION, "meaning"))[0][0] in {"kettle", "toaster"}
            (document, how, score), = await search(CODE_QUESTION)
            assert (document, how) == ("code", "both") and score is not None
            # No word is shared: words alone find nothing, both find it by meaning.
            assert await search(CAR_QUESTION, "words") == []
            assert (await search(CAR_QUESTION))[0][:2] == ("parking", "meaning")

            # No row of another tenant, by any way.
            for by in ("both", "meaning", "words"):
                assert await search(CODE_QUESTION, by, 20, eve) == []

            # By words no model is asked, and there is no score.
            asked = len(seen.embedded)
            assert await search("XR-200", "words") == [("code", "words", None)]
            assert len(seen.embedded) == asked

            # A code passes min_score (0.9 here); shared filler words do not.
            found = await client.call("POST", "/manuals/ask", {"question": CODE_QUESTION}, ann)
            assert found.status == 200 and found.json["found"] is True, found.text
            chats = len(seen.chats)
            nothing = await client.call("POST", "/manuals/ask", {"question": "Who is the king of the north?"}, ann)
            assert nothing.json["found"] is False and len(seen.chats) == chats, nothing.text
            other = await client.call("POST", "/manuals/ask", {"question": CODE_QUESTION}, eve)
            assert other.json["found"] is False and len(seen.chats) == chats, other.text


async def test_the_language_is_checked_and_another_one_is_migrated(tmp_path, monkeypatch, serving):
    with _provider.provider() as (_, base):
        _, lines = own_database("rag_language")
        settings(tmp_path, base, lines, 'language = "klingon"\n')
        wrong = migrate(tmp_path)
        assert wrong.returncode != 0 and "klingon" in wrong.stdout + wrong.stderr, (wrong.stdout, wrong.stderr)
        for language in ("simple", "english"):
            settings(tmp_path, base, lines, f'language = "{language}"\n')
            done = migrate(tmp_path)
            assert done.returncode == 0, (done.stdout, done.stderr)
        async with serving(load(tmp_path, monkeypatch, "rag_language_app")) as (client, _):
            ann = client.bearer("ann")
            body = {"name": "kettle", "text": "Cleaning the kettles."}
            assert (await client.call("POST", "/manuals/upload", body, ann)).json == "stored"
            # "english" reads a word in every form.
            found = await client.call("POST", "/manuals/search", {"question": "clean a kettle", "by": "words"}, ann)
            assert [one["source"]["document"] for one in found.json] == ["kettle"], found.text


def psql(address: str, sql: str) -> None:
    done = subprocess.run(["psql", address, "-v", "ON_ERROR_STOP=1", "-qc", sql], capture_output=True, text=True)
    assert done.returncode == 0, done.stderr


async def test_an_old_table_gets_the_words_of_its_rows(tmp_path, monkeypatch, serving):
    address, lines = own_database("rag_old")
    with _provider.provider() as (seen, base):
        settings(tmp_path, base, lines)
        assert migrate(tmp_path).returncode == 0
        async with serving(load(tmp_path, monkeypatch, "rag_old_app")) as (client, _):
            body = {"name": "code", "text": DOCS["code"]}
            assert (await client.call("POST", "/manuals/upload", body, client.bearer("ann"))).json == "stored"
        # The table as a version without the words left it, with its row.
        psql(address, "ALTER TABLE v2_rag_chunks DROP COLUMN words_simple")
        psql(address, "DELETE FROM vector2_module_steps WHERE name LIKE 'words%'")
        asked = len(seen.embedded)
        done = migrate(tmp_path)
        assert done.returncode == 0, (done.stdout, done.stderr)
        async with serving(load(tmp_path, monkeypatch, "rag_old_app")) as (client, _):
            found = await client.call("POST", "/manuals/search", {"question": "XR-200", "by": "words"},
                                      client.bearer("ann"))
            assert [one["source"]["document"] for one in found.json] == ["code"], found.text
            assert len(seen.embedded) == asked
