"""Language negotiation at the HTTP boundary and in Python handlers."""

import asyncio

import pytest

from conftest import TCP, file_app
from vector2 import App, Caller, Invalid, StartupError, command, query, unit

Language = pytest.importorskip("vector2.languages").Language

CONFIG = """
[modules]
use = ["languages"]
[languages]
fallback = "en"
available = ["en", "de"]
keys = ["welcome(name)", "items(count)", "error.E_VALIDATION"]
"""
EN = """
welcome = "Hello {name}"
[items]
one = "{count} item"
other = "{count} items"
[error]
E_VALIDATION = "Invalid input"
"""
DE = """
welcome = "Hallo {name}"
[items]
one = "{count} Artikel"
other = "{count} Artikel"
[error]
E_VALIDATION = "Ungültige Eingabe"
"""


@unit
class Words:
    @query(public=True)
    async def hello(self, language: Language) -> str:
        await asyncio.sleep(0)
        return language.text("welcome", name="{name}")

    @query(public=True)
    def total(self, language: Language, count: int) -> str:
        return language.text("items", count=count)

    @query(public=True)
    def plain(self) -> int:
        return 7

    @query(public=True)
    def fail(self) -> str:
        raise Invalid("original")


@unit
class Secret:
    @query(allow="words.read")
    def private(self, language: Language, caller: Caller) -> str:
        return language.text("welcome", name=caller.tenant)


@pytest.fixture
def catalogs(tmp_path):
    folder = tmp_path / "locales"
    folder.mkdir()
    (folder / "en.toml").write_text(EN, encoding="utf-8")
    (folder / "de.toml").write_text(DE, encoding="utf-8")
    return tmp_path


async def test_independent_languages_and_immutable_catalogs(catalogs, serving):
    app = file_app(catalogs, TCP + CONFIG, Words)
    async with serving(app) as (client, _):
        (catalogs / "locales/de.toml").write_text("invalid", encoding="utf-8")
        async def hello(header):
            return await client.call("GET", "/words/hello", headers={"accept-language": header})

        replies = await asyncio.gather(hello("en;q=0.3,de-AT;q=0.8"), hello("fr"), hello("de;q=0,en"))
        for reply, tag, greeting in zip(replies, ["de", "en", "en"], ["Hallo", "Hello", "Hello"], strict=True):
            assert reply.status == 200
            assert reply.json == greeting + " {name}"
            assert reply.headers["content-language"] == tag
            assert "accept-language" in reply.headers["vary"].lower()
        for count, expected in [(1, "1 item"), (2, "2 items")]:
            reply = await client.call("GET", f"/words/total?count={count}")
            assert reply.json == expected
        reply = await client.call("GET", "/words/plain", headers={"accept-language": "de"})
        assert reply.json == 7
        assert "content-language" not in reply.headers
        assert "accept-language" not in reply.headers.get("vary", "").lower()


@pytest.mark.parametrize("problem", [True, False])
async def test_only_error_message_changes(catalogs, serving, problem):
    config = TCP + ('errors = "problem"\n' if problem else "") + CONFIG
    async with serving(file_app(catalogs, config, Words)) as (client, _):
        reply = await client.call("GET", "/words/fail", headers={"accept-language": "de"})
        assert reply.status == 400
        error = reply.json if problem else reply.json["error"]
        assert error["code"] == "E_VALIDATION"
        assert error["detail" if problem else "message"] == "Ungültige Eingabe"
        assert reply.headers["content-language"] == "de"


async def test_language_does_not_change_permissions(catalogs, monkeypatch, serving):
    monkeypatch.chdir(catalogs)
    tokens = {"first": Caller("one", "a", ("words.read",)), "second": Caller("two", "b")}
    app = App(Secret, config=TCP + CONFIG, tokens=tokens)
    async with serving(app) as (client, _):
        for token, status in [(None, 401), ("second", 403), ("first", 200)]:
            headers = {"accept-language": "de"}
            if token:
                headers.update(client.bearer(token))
            reply = await client.call("GET", "/secret/private", headers=headers)
            assert reply.status == status
            if status == 200:
                assert reply.json == "Hallo one"


@pytest.mark.parametrize("broken", [None, DE.replace("welcome", "unknown"), DE.replace("{name}", "{other}")])
async def test_broken_catalog_stops_start(catalogs, serving, broken):
    path = catalogs / "locales/de.toml"
    if broken is None:
        path.unlink()
    else:
        path.write_text(broken, encoding="utf-8")
    with pytest.raises(StartupError):
        async with serving(file_app(catalogs, TCP + CONFIG, Words)):
            pytest.fail("the app served with a broken catalog")


@pytest.mark.parametrize("mark", [query(share=True), command(once=True)])
def test_replay_cannot_cross_languages(mark):
    @unit
    class Cached:
        @mark
        async def message(self, language: Language) -> str:
            return language.tag

    with pytest.raises(StartupError, match="share=True|once=True"):
        App(Cached, config=TCP)


async def test_language_requires_the_module(serving):
    with pytest.raises(StartupError, match="languages"):
        async with serving(App(Words, config=TCP)):
            pytest.fail("Language was accepted without a catalog")
