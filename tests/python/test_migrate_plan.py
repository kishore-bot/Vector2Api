"""`vector2 migrate --plan` of uat and release says when `migrate` would not run.
Needs the modules `db` and `sqlite`."""

from pathlib import Path

import pytest
import vector2

from conftest import TCP
from vector2 import App, _loop, query, repo, unit
from vector2.db import Model, db, get, key

if any(not (Path(vector2.__file__).parent / module / "module.toml").is_file() for module in ("db", "sqlite")):
    pytest.skip("install db and sqlite", allow_module_level=True)


class Word(Model, table="word"):
    id: int = key()


class Noted(Model, table="word"):
    id: int = key()
    note: str | None = None


@repo
class Words:
    @db
    def one(self, id: int) -> Word:
        return get(Word, id)


@repo
class NotedWords:
    @db
    def one(self, id: int) -> Noted:
        return get(Noted, id)


@unit
class Show:
    words: Words

    @query(public=True)
    async def one(self, id: int) -> Word:
        return await self.words.one(id)


@unit(path="/show")
class Later:
    words: NotedWords

    @query(public=True)
    async def one(self, id: int) -> Noted:
        return await self.words.one(id)


def app(folder, unit_class=Show):
    lines = f'kind = "sqlite"\nname = "{folder.as_posix()}/plan_test.db"'
    return App(unit_class, config=f'{TCP}[modules]\nuse = ["db", "sqlite"]\n[db]\n{lines}\n')


class Job:
    def __init__(self, words):
        self.left = [("db.command/1", "", words)]
        self.code, self.text = None, ""

    def next(self):
        return self.left.pop(0) if self.left else None

    def done(self, code, text):
        self.code, self.text = code, text


async def command(made, folder, flavor, *words):
    job = Job(list(words))
    await _loop._command(made, job, str(folder), flavor)
    return job.code, job.text


@pytest.mark.parametrize("flavor", ["uat", "release"])
async def test_a_plan_does_not_say_all_is_well_while_models_are_not_recorded(tmp_path, flavor):
    code, text = await command(app(tmp_path), tmp_path, "dev", "migrate")
    assert code == 0, text
    code, text = await command(app(tmp_path), tmp_path, flavor, "migrate", "--plan")
    assert code == 0 and "needs an approval" in text, text
    code, text = await command(app(tmp_path, Later), tmp_path, flavor, "migrate", "--plan")
    assert code == 3 and "run vector2 db generate in dev" in text, text
    assert "needs an approval" not in text, text
