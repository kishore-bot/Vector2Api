"""A feature with a row and its lines in a second table."""

MODEL = '''from typing import Annotated

from vector2.db import Index, Model, Ref, key, now


class Row(Model, table="$name", tenant=True):
    id: int = key()
    tenant_id: str
    title: str
    amount: int
    created: datetime = now()


class Line(Model, table="${name}_lines", tenant=True):
    id: int = key()
    tenant_id: str
    parent_id: Annotated[int, Ref(Row), Index()]
    label: str
    qty: int
'''

DTO = '''from dataclasses import dataclass
from datetime import datetime
from typing import Annotated

from vector2 import MaxLen, MinLen, Range
from vector2.db import Children

from features.$name.model import Line

Text = Annotated[str, MinLen(1), MaxLen(80)]
Amount = Annotated[int, Range(min=0, max=99_999)]


@dataclass
class NewLine:
    label: Text
    qty: Amount


@dataclass
class NewRow:
    title: Text
    amount: Amount
    lines: Annotated[list[NewLine], MaxLen(10)]


@dataclass
class ChangedRow:
    title: Text
    amount: Amount


@dataclass
class RowOut:
    id: int
    title: str
    amount: int
    created: datetime


@dataclass
class RowPage:
    items: list[RowOut]
    next: str | None


@dataclass
class LineOut:
    id: int
    label: str
    qty: int


@dataclass
class RowFull:
    id: int
    title: str
    amount: int
    lines: Annotated[list[LineOut], Children(Line.parent_id, limit=100)]
'''

ERRORS = '''from vector2 import NotFound


class RowNotFound(NotFound):
    """There is no row with this id."""

    code = "E_${code}_NOT_FOUND"
'''

REPO = '''from vector2 import repo
from vector2.db import add, change, db, find, get, load, page

from features.$name.dto import ChangedRow, LineOut, NewLine, RowFull, RowOut, RowPage
from features.$name.model import Line, Row


@repo
class ${Name}Repo:
    @db
    def add(self, title: str, amount: int) -> Row:
        return add(Row(title=title, amount=amount))

    @db
    def add_line(self, parent: int, new: NewLine) -> Line:
        return add(Line(parent_id=parent, label=new.label, qty=new.qty))

    @db
    def one(self, id: int) -> RowOut:
        return get(Row, id, into=RowOut)

    @db
    def full(self, id: int) -> RowFull:
        return load(RowFull, id)

    @db
    def page(self, size: int, cursor: str | None) -> RowPage:
        return page(Row, into=RowPage, order=Row.id, size=size, cursor=cursor)

    @db
    def change(self, id: int, new: ChangedRow) -> list[RowOut]:
        change(Row, where=[Row.id == id], title=new.title, amount=new.amount)
        return find(Row, into=RowOut, where=[Row.id == id], limit=1)
'''

SERVICE = '''from vector2 import service

from features.$name.dto import ChangedRow, LineOut, NewLine, NewRow, RowFull, RowOut, RowPage
from features.$name.errors import RowNotFound
from features.$name.repo import ${Name}Repo


@service
class ${Name}Service:
    repo: ${Name}Repo

    async def add(self, new: NewRow) -> RowOut:
        row = await self.repo.add(new.title, new.amount)
        for line in new.lines:
            await self.repo.add_line(row.id, line)
        return RowOut(row.id, row.title, row.amount, row.created)

    async def full(self, id: int) -> RowFull:
        return await self.repo.full(id)

    async def page(self, size: int, cursor: str | None) -> RowPage:
        return await self.repo.page(size, cursor)

    async def change(self, id: int, new: ChangedRow) -> RowOut:
        rows = await self.repo.change(id, new)
        if not rows:
            raise RowNotFound(f"there is no row {id}")
        return rows[0]

    async def add_line(self, id: int, new: NewLine) -> LineOut:
        # The parent must be a row of this tenant, else 404.
        await self.repo.one(id)
        line = await self.repo.add_line(id, new)
        return LineOut(line.id, line.label, line.qty)
'''

UNIT = '''from typing import Annotated

from vector2 import Created, NotFound, Range, command, query, unit

from core.access import Perm
from features.$name.dto import ChangedRow, LineOut, NewLine, NewRow, RowFull, RowOut, RowPage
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

    @query(path="/{id}", allow=Perm.${CODE}_READ, errors=[NotFound])
    async def full(self, id: int) -> RowFull:
        return await self.service.full(id)

    @command(path="/{id}", method="PUT", allow=Perm.${CODE}_WRITE, errors=[RowNotFound])
    async def change(self, id: int, new: ChangedRow) -> RowOut:
        return await self.service.change(id, new)

    @command(path="/{id}/lines", allow=Perm.${CODE}_WRITE, errors=[NotFound])
    async def add_line(self, id: int, new: NewLine) -> LineOut:
        return await self.service.add_line(id, new)
'''

FILES = {"model.py": MODEL, "dto.py": DTO, "errors.py": ERRORS, "repo.py": REPO,
         "service.py": SERVICE, "unit.py": UNIT}
