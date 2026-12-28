"""`[db] migrate = "start"` counts for `app.serve()` too: the tables of a module are
made before the module looks for them."""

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


async def test_serve_makes_the_tables_that_a_module_needs(serving, tmp_path):
    config = (f'[server]\nhttp_tcp = true\n[modules]\nuse = ["db", "sqlite", "jobs"]\n'
              f'[db]\nkind = "sqlite"\nname = "{tmp_path.as_posix()}/start.db"\nmigrate = "start"\n')
    # Without the fix: "jobs: the tables cannot be read; run `vector2 migrate`".
    async with serving(App(Shop, config=config)):
        pass
