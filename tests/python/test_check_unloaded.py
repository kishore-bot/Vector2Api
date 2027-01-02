"""`vector2 check` of an app that does not load says its own mistake, and never
that nothing uses a section: that cannot be known without the classes."""

import json
import subprocess
import sys

CONFIG = '[app]\nname = "t"\n'
GOOD = """from vector2 import App, query, unit


@unit
class Hello:
    @query(path="/", public=True)
    async def hello(self) -> str:
        return "hi"


app = App(Hello)
"""


def check(folder, config: str, app: str) -> tuple[int, str]:
    (folder / "vector.toml").write_text(config, encoding="utf-8")
    (folder / "app.py").write_text(app, encoding="utf-8")
    done = subprocess.run([sys.executable, "-m", "vector2", "check", "--json"], cwd=folder,
                          capture_output=True, text=True, timeout=60)
    problems = json.loads(done.stdout.strip().splitlines()[-1])["problems"]
    return done.returncode, "\n".join(problem["text"] for problem in problems)


def test_an_import_error_is_the_only_mistake(tmp_path):
    code, said = check(tmp_path, CONFIG, "import nothere\n" + GOOD)
    assert code != 0 and "nothere" in said and "nothing uses it" not in said, said
    assert len(said.splitlines()) == 1, said


def test_an_annotation_that_does_not_resolve_is_the_only_mistake(tmp_path):
    code, said = check(tmp_path, CONFIG + "[shop]\nx = 1\n", GOOD.replace("-> str", "-> Nothing"))
    assert code != 0 and "Nothing" in said and "nothing uses it" not in said, said


def test_a_wrong_value_is_said_beside_the_mistake_of_the_app(tmp_path):
    code, said = check(tmp_path, "[app]\nname = 5\n", "import nothere\n")
    assert code != 0 and "nothere" in said and "[app]" in said, said


def test_a_good_app_has_no_problem_and_an_unused_section_is_one(tmp_path):
    code, said = check(tmp_path, CONFIG, GOOD)
    assert code == 0 and "nothing uses it" not in said, said
    code, said = check(tmp_path, CONFIG + "[other]\nx = 1\n", GOOD)
    assert code != 0 and "[other], but nothing uses it" in said, said


def test_a_module_that_is_not_installed_is_said_once_with_what_to_do(tmp_path):
    code, said = check(tmp_path, CONFIG + '[modules]\nuse = ["nosuch"]\n', GOOD)
    what = "the module nosuch is not installed. Run: vector2 install nosuch"
    assert code != 0 and said == what, said
    # In the terminal too.
    done = subprocess.run([sys.executable, "-m", "vector2", "check"], cwd=tmp_path, capture_output=True, text=True, timeout=60)
    assert (done.stdout + done.stderr).count(what) == 1, done.stdout + done.stderr
