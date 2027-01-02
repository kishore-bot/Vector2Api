"""`vector2 check` on a `@db` function that the start refuses.

Needs the module `sqlite`."""

import json
import subprocess
import sys

import pytest

pytest.importorskip("vector2.sqlite")

APP = '''from vector2 import App, query, unit
from vector2.db import Model, db, find, key


class Note(Model):
    id: int = key()
    title: str


@unit
class Notes:
    @query(public=True)
    @db
    def begin(self, text: str) -> list[Note]:
        return find(Note, where=[Note.title.startswith(text)], limit=5)


app = App(Notes)
'''
CONFIG = '[modules]\nuse = ["db", "sqlite"]\n[db]\nkind = "sqlite"\nname = "notes.db"\n'


def test_a_function_that_the_start_refuses_is_an_error_of_check(tmp_path):
    (tmp_path / "vector.toml").write_text(CONFIG, encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    done = subprocess.run(
        [sys.executable, "-m", "vector2", "check", "--json"], cwd=tmp_path, capture_output=True, text=True, timeout=60
    )
    problems = json.loads(done.stdout.splitlines()[-1])["problems"]
    said = [one for one in problems if "startswith" in one["text"]]
    assert done.returncode == 1 and [one["level"] for one in said] == ["error"], done.stdout + done.stderr
    assert said[0]["at"]["file"] == "app.py", said


TWICE = '''from vector2 import App, query, unit
from vector2.db import Model, count, db, find, key


class Note(Model, tenant=True):
    id: int = key()
    title: str


@unit
class Notes:
    @query(public=True)
    @db
    def all(self) -> list[Note]:
        return find(Note, limit=5)

    @query(public=True)
    @db
    def number(self) -> int:
        return count(Note)


app = App(Notes)
'''


def checked(folder, app, config):
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(app, encoding="utf-8")
    return subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=folder, capture_output=True, text=True, timeout=60)


def test_one_mistake_in_a_model_is_said_once(tmp_path):
    done = checked(tmp_path, TWICE, CONFIG)
    assert done.returncode == 1 and (done.stdout + done.stderr).count("needs a tenant column") == 1, done.stdout + done.stderr


def test_a_key_that_the_engine_fills_in_says_what_to_do(tmp_path):
    pytest.importorskip("vector2.db")
    config = CONFIG.replace('"sqlite"]', '"sqlite", "static"]', 1) + '[static]\nfolder = "."\n'
    done = checked(tmp_path, APP.replace(".startswith(", ".starts_with("), config)
    said = done.stdout + done.stderr
    assert done.returncode == 1 and "[static] has the key folder" in said and "another key, such as dir" in said, said


def test_a_personal_field_that_no_erase_would_empty_is_refused(tmp_path):
    app = APP.replace("import Model,", "import Model, Personal,").replace(
        "    title: str\n", "    title: str\n    mail: Annotated[str | None, Personal()] = None\n").replace(
        ".startswith(", ".starts_with(").replace("from vector2 import", "from typing import Annotated\n\nfrom vector2 import", 1)
    done = checked(tmp_path, app, CONFIG)
    said = done.stdout + done.stderr
    assert done.returncode == 1 and "Note.mail: Personal() fields are emptied by erase" in said, said


AGENT = '''from vector2 import App, Caller, query, unit
from vector2.agents import Agent, agent


@unit
class Help:
    @agent("Help.", tools=["Help.%s", "rag:manuals"], allow="help")
    async def ask(self, question: str) -> Agent:
        """The body never runs."""

    @query(public=True)
    def hours(self) -> str:
        return "9 to 5"


app = App(Help, tokens={"ann": Caller("one", "ann", ("help",))})
'''
WITH_AI = '''[modules]
use = ["ai", "agents"]
[ai]
provider = "openai"
model = "small"
base_url = "http://127.0.0.1:9/v1"
'''


def test_a_tool_of_an_agent_that_names_no_route_is_an_error_of_check(tmp_path):
    pytest.importorskip("vector2.agents")
    done = checked(tmp_path, AGENT % "remove", WITH_AI)
    said = done.stdout + done.stderr
    assert done.returncode == 1 and "Help.ask: the app has no route Help.remove" in said, said
    assert "rag:manuals" not in said, said
    done = checked(tmp_path, AGENT % "hours", WITH_AI)
    assert done.returncode == 0, done.stdout + done.stderr
