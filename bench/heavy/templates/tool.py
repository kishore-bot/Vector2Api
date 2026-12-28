"""A feature without a table: a large body, a form with a file, a file, a header, a stream."""

DTO = '''from dataclasses import dataclass
from typing import Annotated

from vector2 import MaxLen, MaxSize, MinLen, Range, Upload

Name = Annotated[str, MinLen(1), MaxLen(80)]


@dataclass
class SheetRow:
    sku: Name
    name: Name
    quantity: Annotated[int, Range(min=1, max=1000)]
    price: Annotated[int, Range(min=0, max=1_000_000)]


@dataclass
class Sheet:
    rows: Annotated[list[SheetRow], MinLen(1), MaxLen(2000)]


@dataclass
class PricedRow:
    sku: str
    amount: int


@dataclass
class PricedSheet:
    rows: list[PricedRow]
    total: int


@dataclass
class NewFile:
    label: Name
    blob: Annotated[Upload, MaxSize("64 KB")]


@dataclass
class StoredFile:
    label: str
    size: int
    total: int


@dataclass
class Echo:
    trace: str
    tenant: str


@dataclass
class Tick:
    tenant: str
    n: int
'''

SERVICE = '''from vector2 import Caller, service

from features.$name.dto import Echo, PricedRow, PricedSheet, Sheet, StoredFile


@service
class ${Name}Service:
    def priced(self, sheet: Sheet) -> PricedSheet:
        rows = [PricedRow(one.sku, one.quantity * one.price) for one in sheet.rows]
        return PricedSheet(rows, sum(one.amount for one in rows))

    def stored(self, label: str, data: bytes) -> StoredFile:
        return StoredFile(label, len(data), sum(data))

    def report(self, caller: Caller, number: int) -> bytes:
        return f"{caller.tenant},{number}\\\\n".encode() * 200

    def echo(self, caller: Caller, trace: str) -> Echo:
        return Echo(trace, caller.tenant)
'''

UNIT = '''from collections.abc import AsyncIterator
from typing import Annotated

from vector2 import Accepted, Caller, File, Form, Header, Range, command, query, stream, unit

from core.access import Perm
from features.$name.dto import Echo, NewFile, PricedSheet, Sheet, StoredFile, Tick
from features.$name.service import ${Name}Service


@unit(path="/$name")
class ${Name}:
    service: ${Name}Service

    @command(path="/sheet", allow=Perm.${CODE}_WRITE)
    async def sheet(self, sheet: Sheet) -> PricedSheet:
        return self.service.priced(sheet)

    @command(path="/upload", allow=Perm.${CODE}_WRITE, success=Accepted())
    async def upload(self, new: Annotated[NewFile, Form()]) -> StoredFile:
        return self.service.stored(new.label, await new.blob.read())

    @query(path="/file", allow=Perm.${CODE}_READ)
    async def file(self, caller: Caller, number: int) -> File:
        return File.of(self.service.report(caller, number), "report.csv")

    @query(path="/echo", allow=Perm.${CODE}_READ)
    async def echo(self, caller: Caller, trace: Annotated[str, Header("X-Trace")]) -> Echo:
        return self.service.echo(caller, trace)

    @stream(path="/feed", allow=Perm.${CODE}_READ)
    async def feed(self, caller: Caller, rows: Annotated[int, Range(min=1, max=100)] = 20
                   ) -> AsyncIterator[Tick]:
        for n in range(rows):
            yield Tick(caller.tenant, n)
'''

FILES = {"dto.py": DTO, "service.py": SERVICE, "unit.py": UNIT}
