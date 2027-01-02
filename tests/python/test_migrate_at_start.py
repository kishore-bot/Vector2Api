"""`[db] migrate = "start"` counts for `app.serve()` too: the files of migrations/
are applied before a module looks for its tables."""

import subprocess
import sys

APP = """
from vector2 import App, query, unit
from vector2.jobs import job


@unit
class Shop:
    @job(retries=0)
    async def receipt(self, order: str) -> None:
        pass

    @query(public=True)
    async def look(self) -> str:
        return "ok"


app = App(Shop)
"""

SERVE = """
import asyncio

from app import app


async def main():
    async with app.serve(port=0):
        print("served")


asyncio.run(main(), loop_factory=asyncio.SelectorEventLoop)
"""


def test_serve_makes_the_tables_that_a_module_needs(tmp_path):
    (tmp_path / "vector.toml").write_text(
        '[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "jobs"]\n'
        '[db]\nkind = "sqlite"\nname = "start.db"\nmigrate = "start"\n', encoding="utf-8")
    (tmp_path / "app.py").write_text(APP, encoding="utf-8")
    (tmp_path / "serve.py").write_text(SERVE, encoding="utf-8")

    def ran(*words):
        done = subprocess.run([sys.executable, *words], cwd=tmp_path, capture_output=True, text=True, timeout=60)
        assert done.returncode == 0, done.stdout + done.stderr
        return done.stdout

    # The file of the migration, and no database yet.
    ran("-m", "vector2", "db", "generate")
    assert list(tmp_path.glob("migrations/*"))
    for found in tmp_path.glob("**/start.db*"):
        found.unlink()
    assert "served" in ran("serve.py")
