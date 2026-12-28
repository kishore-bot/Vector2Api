"""A feature with one table: add, one, page, change and one route of its variant."""

MODEL = '''from typing import Annotated

from vector2.db import Index, Model, key, now


class Row(Model, table="$name", tenant=True):
    id: int = key()
    tenant_id: str
    title: str
    amount: int
    bucket: Annotated[str, Index()]
$extra_model    job_done: bool = False
    event_done: bool = False
    created: datetime = now()
'''

DTO = '''from dataclasses import dataclass
from datetime import datetime
from typing import Annotated

from vector2 import MaxLen, MinLen, Range

Text = Annotated[str, MinLen(1), MaxLen(80)]
Amount = Annotated[int, Range(min=0, max=99_999)]


@dataclass
class NewRow:
    title: Text
    amount: Amount
    bucket: Text
$extra_new

@dataclass
class RowOut:
    id: int
    title: str
    amount: int
    bucket: str
$extra_out    created: datetime


@dataclass
class RowPage:
    items: list[RowOut]
    next: str | None
$dto_variant'''

ERRORS = '''from vector2 import NotFound


class RowNotFound(NotFound):
    """There is no row with this id."""

    code = "E_${code}_NOT_FOUND"
'''

REPO = '''from vector2 import repo
from vector2.db import $db_words

from features.$name.dto import $repo_dtos
from features.$name.model import Row


@repo
class ${Name}Repo:
    @db
    def add(self, new: NewRow) -> Row:
        return add(Row(title=new.title, amount=new.amount, bucket=new.bucket$extra_add,
                       job_done=False, event_done=False))

    $cached@db
    def find(self, id: int) -> list[RowOut]:
        return find(Row, into=RowOut, where=[Row.id == id], limit=1)

    @db
    def page(self, size: int, cursor: str | None) -> RowPage:
        return page(Row, into=RowPage, order=Row.id, size=size, cursor=cursor)

    @db
    def change(self, id: int, new: NewRow) -> list[RowOut]:
        change(Row, where=[Row.id == id], title=new.title, amount=new.amount, bucket=new.bucket)
        return find(Row, into=RowOut, where=[Row.id == id], limit=1)
$repo_variant$repo_job$repo_event'''

SERVICE = '''$service_imports
from vector2 import service
$work_imports
from features.$name.dto import $service_dtos
from features.$name.errors import RowNotFound
from features.$name.model import Row
from features.$name.repo import ${Name}Repo
$event_class

@service
class ${Name}Service:
    repo: ${Name}Repo
$send
    async def add(self, new: NewRow) -> Row:
        row = await self.repo.add(new)
$after_add        return row

    async def one(self, id: int) -> RowOut:
        return self._found(id, await self.repo.find(id))

    async def page(self, size: int, cursor: str | None) -> RowPage:
        return await self.repo.page(size, cursor)

    async def change(self, id: int, new: NewRow) -> RowOut:
        return self._found(id, await self.repo.change(id, new))
$service_variant$service_job$service_event
    def _found(self, id: int, rows: list[RowOut]) -> RowOut:
        if not rows:
            raise RowNotFound(f"there is no row {id}")
        return rows[0]
'''

UNIT = '''$unit_imports
from vector2 import $unit_words

from core.access import Perm
from features.$name.dto import $unit_dtos
from features.$name.errors import RowNotFound
from features.$name.service import ${Name}Service

Size = Annotated[int, Range(min=1, max=100)]


@unit(path="/$name")
class ${Name}:
    service: ${Name}Service

    @command(path="/", allow=Perm.${CODE}_WRITE, success=Created("/$name/{id}"))
    async def add(self, new: NewRow) -> RowOut:
        return await self.service.add(new)

    @query(path="/", allow=Perm.${CODE}_READ)
    async def page(self, size: Size = 20, cursor: str | None = None) -> RowPage:
        return await self.service.page(size, cursor)
$unit_variant
    @query(path="/{id}", allow=Perm.${CODE}_READ, errors=[RowNotFound])
    async def one(self, id: int) -> RowOut:
        return await self.service.one(id)

    @command(path="/{id}", method="PUT", allow=Perm.${CODE}_WRITE, errors=[RowNotFound])
    async def change(self, id: int, new: NewRow) -> RowOut:
        return await self.service.change(id, new)
'''

FILES = {"model.py": MODEL, "dto.py": DTO, "errors.py": ERRORS, "repo.py": REPO,
         "service.py": SERVICE, "unit.py": UNIT}
