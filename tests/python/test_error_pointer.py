"""`vector2 check`, `dev` and `run` show the line of a mistake with `^^^^` under the
word that is wrong, and `check --json` gives editors the same place."""

import json
import subprocess
import sys

import pytest

HEAD = """from dataclasses import dataclass
from vector2 import App, Created, command, query, unit


@dataclass
class Hello:
    message: str


"""
END = "\n\napp = App(Greetings)\n"
UNIT = "@unit\nclass Greetings:\n"

# The code after HEAD, the word that is underlined, what the text says, and the hint.
CASES = {
    "an unknown class": (UNIT + "    @query(public=True)\n    def hello(self) -> Helo: ...",
                         "Helo", "name 'Helo' is not defined", "did you mean Hello?"),
    "an unknown class in a text": (UNIT + "    @query(public=True)\n    def hello(self) -> 'list[Helo]': ...",
                                   "Helo", "name 'Helo' is not defined", "did you mean Hello?"),
    "an unknown parameter type": (UNIT + "    @query(public=True)\n    def hello(\n        self,\n        x: list[Helo],\n"
                                  "    ) -> Hello: ...", "Helo", "name 'Helo' is not defined", "did you mean Hello?"),
    "an unknown type of a field": ("@dataclass\nclass Bad:\n    b: Helo\n\n\n" + UNIT
                                   + "    @query(public=True)\n    def hello(self) -> Bad: ...",
                                   "Helo", "name 'Helo' is not defined", "did you mean Hello?"),
    "an unknown type of a unit": (UNIT + "    clock: Helo\n\n    @query(public=True)\n    def hello(self) -> Hello: ...",
                                  "Helo", "name 'Helo' is not defined", "did you mean Hello?"),
    "a wrong parameter": (UNIT + "    @query(public=True)\n    def hello(self, ä: int, x: object) -> Hello: ...",
                          "object", "Greetings.hello(x): object is not supported", ""),
    "a parameter without a type": (UNIT + "    @query(public=True)\n    def hello(self, count) -> Hello: ...",
                                   "count", "Greetings.hello(count) needs a type", ""),
    "a wrong answer": (UNIT + "    @query(public=True)\n    def hello(self) -> object: ...",
                       "object", "Greetings.hello returns object", ""),
    "no answer": (UNIT + "    @query(public=True)\n    def hello(self): ...",
                  "hello", "Greetings.hello needs a return type", ""),
    "a field of the answer": ("@dataclass\nclass Bad:\n    a: str\n    b: object\n\n\n" + UNIT
                              + "    @query(public=True)\n    def hello(self) -> Bad: ...",
                              "object", "Bad.b returns object", ""),
    "two options": (UNIT + '    @query(public=True, fresh="5m")\n    def hello(self) -> Hello: ...',
                    "public=True", "use either public=True or fresh", ""),
    "a path": (UNIT + '    @query(path="/x/{id}", public=True)\n    def hello(self) -> Hello: ...',
               "{id}", "has {id}, but no such parameter", ""),
    "a location": (UNIT + '    @command(public=True, success=Created("/x/{nope}"))\n    def hello(self) -> Hello: ...',
                   "{nope}", "names {nope}", ""),
    "nobody gives it": ("class Clock: ...\n\n\n" + UNIT + "    clock: Clock\n\n    @query(public=True)\n"
                        "    def hello(self) -> Hello: ...",
                        "Clock", "Greetings.clock needs Clock, but nothing provides it", ""),
    "nobody says who calls": (UNIT + '    @query(allow="a:b")\n    def hello(self) -> Hello: ...',
                              "hello", "needs a known caller", ""),
}


def ran(folder, *words, seconds=60):
    command = [sys.executable, "-m", "vector2", *words]
    return subprocess.run(command, cwd=folder, capture_output=True, text=True, encoding="utf-8", timeout=seconds)


def app(folder, code):
    (folder / "app.py").write_text(HEAD + code + END, encoding="utf-8")
    (folder / "vector.toml").write_text('[app]\nname = "t"\n[server]\nhttp_tcp = true\n', encoding="utf-8")


def underlined(text):
    """The line of code, the word over the `^`, and what follows them."""
    lines = text.splitlines()
    under = next(at for at, line in enumerate(lines) if line.split("|")[-1].strip().startswith("^"))
    code, marks = lines[under - 1], lines[under]
    start, count = marks.index("^"), marks.count("^")
    return code, code[start:start + count], marks[start + count:].strip()


@pytest.mark.parametrize("case", CASES)
def test_the_wrong_word_is_underlined(tmp_path, case):
    code, wanted, says, hint = CASES[case]
    app(tmp_path, code)
    check = ran(tmp_path, "check")
    assert check.returncode == 1 and says in check.stderr and "Traceback" not in check.stderr, check.stderr
    line, word, told = underlined(check.stderr)
    assert (word, told) == (wanted, hint), check.stderr
    number = int(line.split("|")[0])
    written = (HEAD + code).splitlines()[number - 1]
    assert line.split("| ", 1)[1] == written and f"app.py:{number}\n" in check.stderr
    # The editor marks the same word.
    answer = json.loads(ran(tmp_path, "check", "--json").stdout.splitlines()[-1])
    (at,) = [one["at"] for one in answer["problems"] if says in one["text"]]
    assert (at["file"], at["line"]) == ("app.py", number)
    assert written[at["column"] - 1:at["end_column"] - 1] == wanted


def test_run_shows_the_same(tmp_path):
    app(tmp_path, UNIT + "    @query(public=True)\n    def hello(self, x: object) -> Hello: ...")
    shown = ran(tmp_path, "run", "--flavor", "dev", "--port", "0").stderr
    assert shown.startswith("error: Greetings.hello(x)") and underlined(shown)[1] == "object", shown


def test_a_mistake_in_another_file_is_shown_there(tmp_path):
    app(tmp_path, UNIT + "    @query(public=True)\n    def hello(self) -> Hello: ...")
    (tmp_path / "parts.py").write_text("from vector2 import query, unit\n\n\n@unit\nclass Orders:\n    @query(public=True)\n"
                                       "    def one(self, x: object) -> str: ...\n", encoding="utf-8")
    text = (tmp_path / "app.py").read_text(encoding="utf-8")
    (tmp_path / "app.py").write_text("from parts import Orders\n" + text.replace("App(Greetings)", "App(Greetings, Orders)"),
                                     encoding="utf-8")
    shown = ran(tmp_path, "check").stderr
    assert "parts.py:7\n" in shown and underlined(shown)[1] == "object", shown


def test_a_syntax_error_gives_the_editor_its_end(tmp_path):
    app(tmp_path, UNIT + "    def hello(self) -> Hello\n        return 1")
    answer = json.loads(ran(tmp_path, "check", "--json").stdout.splitlines()[-1])
    at = answer["problems"][0]["at"]
    assert at["line"] == 12 and at["column"] > 1 and at.get("end_column", 0) >= at["column"], at


def test_an_unknown_name_outside_a_type_keeps_its_traceback(tmp_path):
    app(tmp_path, "made = Helo()\n\n\n" + UNIT + "    @query(public=True)\n    def hello(self) -> Hello: ...")
    shown = ran(tmp_path, "check").stderr
    assert "Traceback" in shown and "made = Helo()" in shown, shown


@pytest.mark.skipif(sys.version_info >= (3, 14), reason="from 3.14 a type may be declared further down")
@pytest.mark.parametrize("name", ["Later", "Greetings"])
def test_a_type_declared_further_down_gets_no_wrong_hint(tmp_path, name):
    app(tmp_path, UNIT + f"    @query(public=True)\n    def hello(self) -> {name}: ...\n\n\n@dataclass\nclass Later:\n    a: str")
    shown = ran(tmp_path, "check").stderr
    assert underlined(shown)[1:] == (name, "") and "Traceback" not in shown, shown
