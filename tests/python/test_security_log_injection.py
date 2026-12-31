"""Text of a client that reaches a log line, here through the message of an
error that nobody caught, moves no terminal and does not take a line back."""

import logging
from dataclasses import dataclass

from conftest import TCP
from vector2 import App, command, unit


@dataclass
class Note:
    name: str


@unit(path="/")
class Room:
    @command(path="/fail", public=True)
    async def fail(self, note: Note) -> str:
        raise ValueError(f"no such name: {note.name}")


NAME = "x\r\x1b[2J\x1b]0;title\x07\x9b31m\u2028end"


async def test_the_log_shows_control_characters_of_a_client_as_text(serving, capfd, monkeypatch):
    for form in ("text", "json"):
        async with serving(App(Room, config=TCP + f'log = "{form}"\n')) as (client, _):
            # As an app that sets up no logging of its own: the lines of the engine.
            monkeypatch.setattr(logging.root, "handlers", [])
            reply = await client.call("POST", "/fail", body={"name": NAME})
            assert reply.status == 500
            out, err = capfd.readouterr()
        logs = out + err
        assert "no such name: x" in logs, logs
        # JSON escapes what JSON must: the C0 characters.
        for raw in ("\r", "\x1b", "\x07") + (("\x9b", "\u2028") if form == "text" else ()):
            assert raw not in logs, (form, raw)


FORGED = "x\nERROR vector2: all is lost"


async def test_a_new_line_of_a_client_starts_no_line_that_looks_like_a_record(serving, capfd, monkeypatch):
    async with serving(App(Room, config=TCP)) as (client, _):
        monkeypatch.setattr(logging.root, "handlers", [])
        assert (await client.call("POST", "/fail", body={"name": FORGED})).status == 500
        out, err = capfd.readouterr()
    lines = (out + err).splitlines()
    # The forged text is there, as a line that visibly continues the record.
    assert "    ERROR vector2: all is lost" in [line[:len("    ERROR vector2: all is lost")] for line in lines], lines
    assert not any(line.startswith("ERROR vector2:") for line in lines), lines
    # The traceback keeps its own lines, one level further in.
    assert "    Traceback (most recent call last):" in lines, lines
