"""The models, the repo and the contract of `test_only.py`."""

from dataclasses import dataclass
from typing import Annotated, Protocol

from vector2 import Feature, contract, query, repo, service
from vector2.db import CountRows, Model, Ref, add, change, count, db, find, get, group, key, page, remove, save
from vector2.db.results import Page


class Task(Model, tenant=True, table="only_task"):
    id: int = key()
    tenant_id: str
    owner_id: str
    title: str


class Note(Model, tenant=True, table="only_note"):
    id: int = key()
    tenant_id: str
    task_id: Annotated[int, Ref(Task)]
    text: str


class Word(Model, table="only_word"):
    """No tenant and no rule: a public route may read it."""

    id: int = key()
    text: str


@dataclass
class ByOwner:
    owner_id: str
    tasks: Annotated[int, CountRows()]


@repo
class Tasks:
    @db
    def create(self, owner: str, title: str) -> Task:
        return add(Task(owner_id=owner, title=title))

    @db
    def titles(self) -> list[Task]:
        return find(Task, order=Task.id, limit=50)

    @db
    def one(self, id: int) -> Task:
        return get(Task, id)

    @db
    def counted(self) -> int:
        return count(Task)

    @db
    def owners(self) -> list[ByOwner]:
        return group(ByOwner)

    @db
    def paged(self) -> Page[Task]:
        return page(Task, order=Task.id, size=10)

    @db
    def rename(self, id: int, title: str) -> None:
        save(Task, id, title=title)

    @db
    def rename_all(self, title: str) -> None:
        change(Task, where=[Task.id > 0], title=title)

    @db
    def drop(self, id: int) -> None:
        remove(Task, where=[Task.id == id])

    @db
    def words(self) -> int:
        return count(Word)

    @db
    def word(self, id: int) -> Word:
        return get(Word, id)

    @db
    def noted(self, task: int, text: str) -> Note:
        return add(Note(task_id=task, text=text))


@contract
class Board(Protocol):
    @query
    async def mine(self) -> list[str]: ...


@service
class BoardService(Board):
    tasks: Tasks

    async def mine(self) -> list[str]:
        return [task.title for task in await self.tasks.titles()]


made = Feature(BoardService)
