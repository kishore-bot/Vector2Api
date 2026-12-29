"""A `@unit` with a start mark that no `App(...)` lists: `vector2 check` warns and
the app still starts."""

import json
import subprocess
import sys

APP = """
from vector2 import App, on_start, query, unit


@unit
class Listed:
    @on_start
    async def warm(self) -> None:
        pass

    @query(public=True)
    async def look(self) -> str:
        return "ok"


@unit
class Forgotten:
    @on_start
    async def warm(self) -> None:
        pass


app = App(Listed)
"""


def test_check_warns_for_the_unit_that_is_not_listed(tmp_path):
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    ran = subprocess.run([sys.executable, "-m", "vector2", "check", "--json"], cwd=tmp_path, capture_output=True, text=True)
    assert ran.returncode == 0, ran.stdout + ran.stderr
    answer = ran.stdout.strip().splitlines()[-1]
    told = json.dumps(json.loads(answer))
    assert "Forgotten.warm" in told and "hook.unlisted" in told, told
    assert "Listed.warm" not in told, told
