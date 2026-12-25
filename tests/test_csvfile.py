"""CSV export and import. The databases are chosen as in test_one_orm.py."""

import csv
import io
import tracemalloc
import uuid
from dataclasses import dataclass
from datetime import date
from decimal import Decimal
from typing import Annotated, Literal

import pytest

from test_one_orm import target
from vector2 import App, Caller, Db, Model, Repo, Reply, Request, StartupError, command, key, query, raw, unit
from vector2.config.settings import _test_database
from vector2.core.unit import MaxLen, Range
from vector2.csvfile import CsvLimits, CsvRejected, csv_reply, read_csv
from vector2.testing import TestApp

__all__ = ["target"]


class CsvItem(Model, table="csv_items", tenant=True):
    id: int = key()
    tenant_id: Annotated[str, MaxLen(64)]
    name: Annotated[str, MaxLen(100)]
    quantity: int


@dataclass
class ItemRow:
    name: str
    quantity: int


@dataclass
class NewItem:
    name: Annotated[str, MaxLen(100)]
    quantity: Annotated[int, Range(1, 1000)] = 1


@dataclass
class Every:
    text: str
    count: int
    price: Decimal
    ratio: float
    day: date
    flag: bool
    code: uuid.UUID
    size: Literal["s", "l"]
    note: str | None = None


# Import


def test_types_quotes_bom_and_line_breaks():
    code = uuid.uuid4()
    data = ("\ufefftext,count,price,ratio,day,flag,code,size,note\r\n"
            f'"a, ""b""\r\nc",-5,1.20,2.5,2026-01-31,TRUE,{code},l,\r\n\r\n'
            f"d,0,3,1,2026-02-01,false,{code},s,hi\r\n").encode()
    first, second = read_csv(data, Every).rows
    assert first == Every('a, "b"\r\nc', -5, Decimal("1.20"), 2.5, date(2026, 1, 31), True, code, "l", None)
    assert second.note == "hi"


def test_bad_lines_are_reported_where_they_start():
    data = b'name,quantity\nann,2\n"two\nlines",0\nbob,x\ncid,3,4\ndan,\n'
    sheet = read_csv(data, NewItem)
    assert [(e.line, e.field) for e in sheet.errors] == [(3, "quantity"), (5, "quantity"), (6, "")]
    assert [row.name for row in sheet.good] == ["ann", "dan"] and sheet.good[1].quantity == 1
    with pytest.raises(CsvRejected) as refused:
        sheet.rows  # noqa: B018 - reading it is the act
    assert refused.value.status == 422 and refused.value.errors == sheet.errors


def test_the_error_list_is_cut_but_counts_all():
    sheet = read_csv(b"name,quantity\n" + b"a,x\n" * 50, NewItem, limits=CsvLimits(max_errors=3))
    assert len(sheet.errors) == 3 and sheet.bad_lines == 50 and not sheet.good


@pytest.mark.parametrize(("data", "said"), [
    (b"name,quantity,tenant_id\na,1,x\n", "no such column"),
    (b"quantity\n1\n", "missing"),
    (b"name,name\na,b\n", "twice"),
    (b"", "empty"),
    (b'name\n"a"b\n', "broken"),
    (b'name\n"never closed\n', "broken"),
    (b"name\n\xff\n", "not UTF-8"),
])
def test_a_wrong_file_is_refused(data, said):
    with pytest.raises(CsvRejected, match=said):
        read_csv(data, NewItem)


@pytest.mark.parametrize(("limits", "said"), [
    (CsvLimits(max_bytes=20), "bytes"),
    (CsvLimits(max_rows=1), "rows"),
    (CsvLimits(max_columns=1), "columns"),
])
def test_limits(limits, said, tmp_path):
    data = b"name,quantity\nann,2\nbob,3\n"
    with pytest.raises(CsvRejected, match=said):
        read_csv(data, NewItem, limits=limits)
    (tmp_path / "f.csv").write_bytes(data)
    with pytest.raises(CsvRejected, match=said):
        read_csv(tmp_path / "f.csv", NewItem, limits=limits)


def test_a_long_cell_is_an_error_of_its_line():
    sheet = read_csv(b"name\n" + b"a" * 30 + b"\n", NewItem, limits=CsvLimits(max_cell=20))
    assert sheet.errors[0].field == "name"


def test_a_model_is_not_a_row():
    with pytest.raises(StartupError, match="every field"):
        read_csv(b"name\n", CsvItem)


# Export


async def _text(reply: Reply) -> str:
    return b"".join([part async for part in reply.body]).decode()


async def test_formulas_are_quoted_and_numbers_stay():
    @dataclass
    class Out:
        text: str
        number: int

    starts = ["=1+1", "+1", "-1", "@a", "\tx", "\rx", "\nx", "plain", ""]
    text = await _text(csv_reply([Out(start, -5) for start in starts], Out))
    rows = list(csv.reader(io.StringIO(text, newline="")))[1:]
    assert [row[0] for row in rows] == ["'=1+1", "'+1", "'-1", "'@a", "'\tx", "'\rx", "'\nx", "plain", ""]
    assert {row[1] for row in rows} == {"-5"}


async def test_a_cell_cannot_be_a_list_and_a_name_cannot_break_the_header():
    @dataclass
    class Bad:
        items: list[int]

    with pytest.raises(StartupError, match="one CSV cell"):
        csv_reply([], Bad)
    with pytest.raises(Exception, match="file name"):
        csv_reply([], ItemRow, name='a"\r\nx: y')


async def test_a_million_rows_need_little_memory():
    async def rows():
        item = ItemRow("=a name of some length", 7)
        for _ in range(1_000_000):
            yield item

    tracemalloc.start()
    lines = 0
    async for part in csv_reply(rows(), ItemRow).body:
        lines += part.count(b"\n")
    peak = tracemalloc.get_traced_memory()[1]
    tracemalloc.stop()
    assert lines == 1_000_001 and peak < 5_000_000


# In an app


@dataclass
class Stored:
    rows: int


@unit
class Items:
    db: Db
    items: Repo[CsvItem]

    @query(path="/export", allow="items:read")
    async def export(self) -> Reply:
        return csv_reply(self.items.find(), ItemRow, name="items.csv")

    @query(path="/plain", allow="items:read")
    def plain(self) -> Reply:
        return csv_reply(self.items.find(), ItemRow)

    @raw("POST", "/import", allow="items:write")
    async def upload(self, request: Request) -> Reply:
        sheet = read_csv(request.body, NewItem)
        if sheet.errors:
            return Reply.json(sheet.errors, status=422)
        rows = await self.db.add_all([CsvItem.of(row) for row in sheet.rows])
        return Reply.json(Stored(len(rows)))


async def test_import_and_export_in_the_callers_tenant(target, monkeypatch):
    monkeypatch.chdir(target.folder)
    monkeypatch.setattr("vector2.csvfile.export.PART", 3)
    rights = ("items:read", "items:write")
    users = {name: Caller(f"t{uuid.uuid4().hex[:8]}", name, rights) for name in ("ann", "bob")}
    async with target.open() as db:
        await db.create_tables(CsvItem)
    token = _test_database.set(target.settings)
    try:
        app = App(Items, config={"compression": {"enabled": True, "threshold": 1}}, tokens=users)
    finally:
        _test_database.reset(token)
    async with TestApp(app) as client:
        async def send(who, body):
            return await client.request("POST", "/items/import", body=body,
                                        headers=[("authorization", f"Bearer {who}"), ("content-type", "text/csv")])

        async def export(who):
            reply = await client.request("GET", "/items/export", headers=[
                ("authorization", f"Bearer {who}"), ("accept-encoding", "gzip")])
            assert reply.status == 200, reply.body
            return list(csv.reader(io.StringIO(reply.body.decode(), newline="")))

        wanted = [[f"item{n}", str(n)] for n in range(1, 11)]
        body = ("name,quantity\n" + "".join(f"{a},{b}\n" for a, b in wanted)).encode()
        assert (await send("ann", body)).json == {"rows": 10}
        assert (await send("bob", b"name\n=theirs\n")).json == {"rows": 1}
        bad = await send("ann", b"name,quantity\ngood,1\nbad,0\n")
        assert bad.status == 422 and bad.json[0]["line"] == 3
        assert await export("ann") == [["name", "quantity"], *wanted]
        assert await export("bob") == [["name", "quantity"], ["'=theirs", "1"]]
        assert (await client.request("GET", "/items/export")).status == 401
        plain = await client.request("GET", "/items/plain", headers=[("authorization", "Bearer ann")])
        assert plain.status == 500  # a plain def has no caller for the later reads
