"""`vector call` against a running server."""

import asyncio
import json

import pytest
from vector2.cli.main import load_app, main

APP = """
from dataclasses import dataclass
from vector2 import App, Caller, Forbidden, command, query, unit

@dataclass
class Note:
    text: str

@unit
class Notes:
    @query(public=True)
    async def echo(self, word: str, times: int = 1) -> list[str]:
        return [word] * times

    @query(path="/by/{name}")
    async def by(self, name: str, caller: Caller) -> str:
        return f"{caller.tenant}:{name}"

    @command
    async def add(self, note: Note) -> Note:
        if note.text == "no":
            raise Forbidden("not this one")
        return note

    @query(public=True)
    async def slow(self) -> str:
        import asyncio
        await asyncio.sleep(30)
        return ""

app = App(Notes, tokens={"t": Caller("blue")})
"""


@pytest.fixture
def file(tmp_path, monkeypatch):
    monkeypatch.delenv("VECTOR_TOKEN", raising=False)
    path = tmp_path / "notes_app.py"
    path.write_text(APP)
    return path


async def run(file, tls, server, *args, ca=True):
    options = ["--app", str(file), "--url", f"https://localhost:{server.port}"]
    options += ["--ca", tls.cert] if ca else []
    return await asyncio.to_thread(main, ["call", *args, *options])


async def test_calls_with_values_body_and_token(file, tls, capsys, monkeypatch):
    async with load_app(str(file)).serve(**tls.files) as server:
        assert await run(file, tls, server, "notes.echo", "word=ä & b", "times=2") == 0
        assert json.loads(capsys.readouterr().out) == ["ä & b", "ä & b"]
        assert await run(file, tls, server, "Notes.by", "name=a/b c", "--token", "t") == 0
        assert json.loads(capsys.readouterr().out) == "blue:a/b c"
        monkeypatch.setenv("VECTOR_TOKEN", "t")
        assert await run(file, tls, server, "Notes.add", "--data", '{"text": "é"}') == 0
        assert json.loads(capsys.readouterr().out) == {"text": "é"}
        note = file.parent / "note.json"
        note.write_text('{"text": "no"}')
        assert await run(file, tls, server, "Notes.add", "--data", f"@{note}") == 1
        out, err = capsys.readouterr()
        assert json.loads(out)["error"]["code"] == "E_FORBIDDEN"
        assert err == "status 403\n"


async def test_the_port_of_the_settings_is_the_default(file, tls, capsys):
    async with load_app(str(file)).serve(**tls.files) as server:
        (file.parent / "vector.toml").write_text(f"[server]\nport = {server.port}\n")
        options = ["--app", str(file), "--ca", tls.cert]
        assert await asyncio.to_thread(main, ["call", "notes.echo", "word=a", *options]) == 0
        assert json.loads(capsys.readouterr().out) == ["a"]
        # --load takes the same way to the address.
        assert await asyncio.to_thread(main, ["call", "notes.echo", "word=a", *options, "--json", "--load", "2"]) == 0
        assert json.loads(capsys.readouterr().out)["load"]["errors"] == 0


async def test_a_given_url_wins_over_the_settings(file, tls, capsys):
    (file.parent / "vector.toml").write_text("[server]\nport = 1\n")
    async with load_app(str(file)).serve(**tls.files) as server:
        assert await run(file, tls, server, "notes.echo", "word=a") == 0
    assert json.loads(capsys.readouterr().out) == ["a"]


async def test_a_call_without_a_token_is_refused_by_the_server(file, tls, capsys):
    async with load_app(str(file)).serve(**tls.files) as server:
        assert await run(file, tls, server, "Notes.by", "name=x") == 1
        assert capsys.readouterr().err == "status 401\n"


async def test_an_unknown_certificate_is_refused(file, tls, capsys):
    async with load_app(str(file)).serve(**tls.files) as server:
        assert await run(file, tls, server, "Notes.echo", "word=x", ca=False) == 1
        out, err = capsys.readouterr()
        assert out == ""
        assert "no connection to" in err and "certificate" in err
        assert server.stats().served == 0


async def test_a_call_has_a_time_limit(file, tls, capsys):
    async with load_app(str(file)).serve(**tls.files) as server:
        async with asyncio.timeout(5):
            assert await run(file, tls, server, "Notes.slow", "--timeout", "0.5") == 1
        assert "no answer from localhost" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("args", "message"),
    [
        (["Notes.nothing"], "there is no operation Notes.nothing. The app has: Notes.add, "),
        (["Notes.echo"], "Notes.echo needs word=..."),
        (["Notes.by"], "Notes.by needs name=..."),
        (["Notes.by", "name=.."], "name cannot be . or .."),
        (["Notes.by", "name=."], "name cannot be . or .."),
        (["Notes.echo", "word"], "write word as name=value"),
        (["Notes.echo", "word=a", "word=b"], "word is given twice"),
        (["Notes.echo", "word=a", "size=2"], "does not know size. It takes word, times"),
        (["Notes.echo", "word=a", "--data", "{}"], "takes no body"),
        (["Notes.add"], "Notes.add needs a body"),
        (["Notes.add", "--data", "{"], "--data is not valid JSON"),
        (["Notes.add", "--data", "@missing.json"], "cannot read missing.json"),
        (["Notes.echo", "word=a", "--url", "http://localhost"], "must start with https://"),
        (["Notes.echo", "word=a", "--ca", "missing.pem"], "cannot read missing.pem"),
    ],
)
def test_mistakes_are_explained(file, capsys, args, message):
    assert main(["call", *args, "--app", str(file)]) == 1
    out, err = capsys.readouterr()
    assert out == ""
    assert err.startswith("error: ") and message in err
    assert "Traceback" not in err
