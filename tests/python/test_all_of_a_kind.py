"""All providers of a kind (`list[T]`): the app serves, and every command that
reads how it is wired answers."""

import json
import subprocess
import sys

import pytest

APP = """from vector2 import App, provider, query, unit


class Dial:
    def name(self) -> str:
        return "?"


@provider
class Left(Dial):
    def name(self) -> str:
        return "left"


@provider
class Right(Dial):
    def name(self) -> str:
        return "right"


@unit
class Panel:
    dials: list[Dial]

    @query(path="/", public=True)
    async def names(self) -> list[str]:
        return [dial.name() for dial in self.dials]


app = App(Panel)
"""


def run(folder, *words):
    (folder / "vector.toml").write_text('[app]\nname = "t"\n', encoding="utf-8")
    (folder / "app.py").write_text(APP, encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", *words], cwd=folder,
                          capture_output=True, text=True, timeout=60)
    assert done.returncode == 0 and "panic" not in done.stderr, done.stdout + done.stderr
    return done.stdout


@pytest.mark.parametrize("words", [("check",), ("check", "--graph"), ("explain",)])
def test_commands_read_a_list(tmp_path, words):
    assert "Panel" in run(tmp_path, *words)


def test_json_for_editors(tmp_path):
    found = json.loads(run(tmp_path, "check", "--json").strip().splitlines()[-1])["problems"]
    assert not [one for one in found if one["level"] == "error"], found
    explained = json.loads(run(tmp_path, "explain", "--json").strip().splitlines()[-1])
    assert any("Panel" in one["id"] for one in explained["units"]), explained["units"]
