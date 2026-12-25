"""`Encrypted()` fields: unreadable at rest, bound to their row, on every database."""

import base64
import dataclasses
import uuid
from typing import Annotated

import pytest
from test_one_orm import Target, target, tenant_name, tenant_of  # noqa: F401 (the fixture)
from vector2 import (
    Access, App, Caller, Can, Children, Conflict, DatabaseError, Db, Deleted, MaxLen, Model, Ref, Role, Select, StartupError, Unique,
    key, provider, query, rule, unit, unscoped,
)
from vector2.config.secret import Secret
from vector2.data.group import CountRows, view_of as group_of
from vector2.data.model import Encrypted, meta_of
from vector2.data.page import plan_page
from vector2.data.port import features
from vector2.data.view import view_of

from data_common import app_on, tables

OLD = base64.b64encode(b"a" * 32).decode()
NEW = base64.b64encode(b"b" * 32).decode()


class Card(Model, table="data_secret_cards", tenant=True):
    id: uuid.UUID = key()
    tenant_id: str
    owner: str
    number: Annotated[str, Encrypted(), MaxLen(20)]
    pin: Annotated[str | None, Encrypted()] = None


class Tag(Model, table="data_secret_tags", tenant=True):
    id: str = key()
    tenant_id: str
    name: Annotated[str, Unique()]
    value: Annotated[str, Encrypted()]


class Diary(Model, table="data_secret_diaries", tenant=True):
    id: uuid.UUID = key()
    tenant_id: str
    day: Annotated[str, Unique()]
    text: Annotated[str, Encrypted()]
    gone: Deleted = None


class Folder(Model, table="data_secret_folders", tenant=True):
    id: int = key()
    tenant_id: str


class Paper(Model, table="data_secret_papers", tenant=True):
    id: uuid.UUID = key()
    tenant_id: str
    folder_id: Annotated[int, Ref(Folder)]
    text: Annotated[str, Encrypted()]


@dataclasses.dataclass
class FolderFull:
    id: int
    papers: Annotated[list[uuid.UUID], Children(Paper.folder_id, only=Paper.id)]


@pytest.fixture
def sealed(target) -> Target:
    target.settings = dataclasses.replace(target.settings, encryption_key=Secret(OLD))
    return target


def keyed(target: Target, current: str | None, old: str | None = None) -> Target:
    settings = dataclasses.replace(
        target.settings,
        encryption_key=None if current is None else Secret(current),
        old_encryption_keys=None if old is None else Secret(old),
    )
    return Target(target.kind, settings, target.folder, target.name)


async def stored(db: Db, card: Card) -> str:
    """What is in the database, read with a model that has no encrypted field."""

    class Raw(Model, table="data_secret_cards", tenant=True):
        id: uuid.UUID = key()
        tenant_id: str
        owner: str
        number: str
        pin: str | None = None

    return (await db.get(Raw, card.id)).number


async def put(db: Db, card: Card, number: str) -> None:
    class Raw(Model, table="data_secret_cards", tenant=True):
        id: uuid.UUID = key()
        tenant_id: str
        owner: str
        number: str
        pin: str | None = None

    await db.update(await db.get(Raw, card.id), number=number)


async def test_it_is_sealed_in_the_database_and_open_to_the_app(sealed) -> None:
    async with tables(sealed, Card, Tag) as db:
        with tenant_of(tenant_name()):
            card = await db.add(Card(owner="ann", number="4111111111111111"))
            assert card.number == "4111111111111111" and card.pin is None
            assert "4111" not in await stored(db, card) and (await stored(db, card)).startswith("v1:")
            assert (await db.get(Card, card.id)).number == card.number
            assert (await db.first(Card)).number == card.number
            assert [c.number for c in await db.all(Card)] == [card.number]
            assert (await db.page(Select(Card))).items[0].number == card.number
            changed = await db.update(card, number="42", pin="1234")
            assert (changed.number, changed.pin) == ("42", "1234")
            assert [c.number for c in await db.add_all([Card(owner="a", number="1"), Card(owner="b", number="2")])] == ["1", "2"]
            if features.ADAPTERS[sealed.kind].features["set_many"]:
                many = await db.set_many(Card, Card.number, {card.id: "77"})
                assert many[0].number == "77" and "77" != await stored(db, card)
            tag = await db.save_by(Tag(id="t1", name="n", value="one"), Tag.name)
            again = await db.save_by(Tag(id="t2", name="n", value="two"), Tag.name)
            assert (again.id, again.value, (await db.get(Tag, tag.id)).value) == ("t1", "two", "two")


async def test_a_deleted_row_is_a_conflict_inside_a_transaction(sealed) -> None:
    async with tables(sealed, Diary) as db:
        with tenant_of(tenant_name()):
            row = await db.save_by(Diary(day="1", text="a"), Diary.day)
            await db.delete(row)
            with pytest.raises(Conflict):
                async with db.transaction():
                    await db.save_by(Diary(day="1", text="b"), Diary.day)


async def test_a_moved_or_changed_value_does_not_open(sealed) -> None:
    async with tables(sealed, Card, Tag) as db:
        with tenant_of(tenant_name()):
            one = await db.add(Card(owner="ann", number="111"))
            two = await db.add(Card(owner="bob", number="222"))
            value = await stored(db, one)
            await put(db, two, value)
            with pytest.raises(DatabaseError, match="does not open"):
                await db.get(Card, two.id)
            await put(db, one, value[:-6] + ("AAAAA=" if value[-6:] != "AAAAA=" else "BBBBB="))
            with pytest.raises(DatabaseError, match="does not open"):
                await db.get(Card, one.id)
            await put(db, one, "plain text")
            with pytest.raises(DatabaseError, match="does not open"):
                await db.get(Card, one.id)


async def test_the_tenant_is_bound_to_the_value(sealed) -> None:
    from vector2.data.crypt import keys_of, open_row, seal_values

    keys = keys_of(sealed.settings)
    meta = meta_of(Card)
    row_id = uuid.uuid4()
    value = seal_values(keys, meta, {"number": "5"}, "one", row_id)["number"]
    card = dataclasses.replace(Card(owner="a", number=value), id=row_id, tenant_id="one")
    assert open_row(keys, meta, card).number == "5"
    with pytest.raises(DatabaseError):
        open_row(keys, meta, dataclasses.replace(card, tenant_id="two"))


async def test_the_table_is_bound_to_the_value(sealed) -> None:
    from vector2.data.crypt import keys_of, open_row, seal_values

    keys = keys_of(sealed.settings)
    row_id = uuid.uuid4()
    diary, paper = Diary(day="1", text="x"), Paper(folder_id=1, text="x")
    value = seal_values(keys, meta_of(Diary), {"text": "x"}, "one", row_id)["text"]
    same = {"id": row_id, "tenant_id": "one", "text": value}
    assert open_row(keys, meta_of(Diary), dataclasses.replace(diary, **same)).text == "x"
    # The same field name, tenant and row id in another table.
    with pytest.raises(DatabaseError, match="does not open"):
        open_row(keys, meta_of(Paper), dataclasses.replace(paper, **same))


async def test_sql_by_hand_does_not_give_an_encrypted_model(sealed) -> None:
    if sealed.kind in ("mongodb", "neo4j"):
        pytest.skip("it has no SQL")
    async with tables(sealed, Card) as db:
        with unscoped(), pytest.raises(TypeError, match="cannot open the Encrypted"):
            await db.sql(t"select id, tenant_id, owner, number, pin from data_secret_cards", into=Card)


async def test_the_key_can_change(sealed) -> None:
    tenant = tenant_name()
    async with tables(sealed, Card, Tag) as db:
        with tenant_of(tenant):
            card = await db.add(Card(owner="ann", number="111"))
    async with keyed(sealed, NEW, OLD).open() as db:
        with tenant_of(tenant):
            assert (await db.get(Card, card.id)).number == "111"
            await db.update(card, number="111")
    async with keyed(sealed, NEW).open() as db:
        with tenant_of(tenant):
            assert (await db.get(Card, card.id)).number == "111"
    for wrong in (keyed(sealed, OLD), keyed(sealed, None)):
        async with wrong.open() as db:
            with tenant_of(tenant):
                with pytest.raises((DatabaseError, StartupError)):
                    await db.get(Card, card.id)


async def test_the_limit_is_on_the_plain_text(sealed) -> None:
    from vector2 import Invalid

    async with tables(sealed, Card, Tag) as db:
        with tenant_of(tenant_name()):
            assert (await db.add(Card(owner="a", number="9" * 20))).number == "9" * 20
            with pytest.raises(Invalid):
                await db.add(Card(owner="a", number="9" * 21))


@pytest.mark.parametrize("key_text", ["short", "!!!!", base64.b64encode(b"x" * 16).decode()])
def test_a_wrong_key_stops_the_start(key_text) -> None:
    from vector2.config.settings import DatabaseSettings
    from vector2.data.crypt import keys_of

    with pytest.raises(StartupError, match="32 random bytes") as error:
        keys_of(DatabaseSettings(name="x", kind="sqlite", encryption_key=Secret(key_text)))
    assert key_text not in str(error.value)


def test_no_query_can_look_into_it() -> None:
    for make in (
        lambda: Select(Card).where(Card.number == "1"),
        lambda: Select(Card).where(Card.number.in_(["1"])),
        lambda: Select(Card).where((Card.owner == "a") | ~(Card.pin == None)),  # noqa: E711
        lambda: Select(Card).where(Card.number.contains("1")),
        lambda: Select(Card).order(Card.number),
        lambda: Card.number.increment(),
    ):
        with pytest.raises(TypeError, match="Encrypted"):
            make()
    with pytest.raises(TypeError, match="Searchable"):
        Card.number.search("1")
    with pytest.raises(StartupError, match="Encrypted"):
        plan_page(Select(Card).page(5), "C.x", False)

    @dataclasses.dataclass
    class ByNumber:
        number: str
        cards: Annotated[int, CountRows()]

    with pytest.raises(StartupError, match="Encrypted"):
        group_of(ByNumber, Card)


def test_declarations_that_cannot_work_stop_early() -> None:
    class Numbered(Model, table="data_secret_numbered"):
        id: int = key()
        text: Annotated[str, Encrypted()]

    class Twice(Model, table="data_secret_twice"):
        id: uuid.UUID = key()
        text: Annotated[str, Encrypted(), Unique()]

    for model, message in [(Numbered, "UUID or str key"), (Twice, "Unique")]:
        with pytest.raises(StartupError, match=message):
            meta_of(model).columns  # noqa: B018


class Note(Model, table="data_secret_notes", tenant=True):
    id: int = key()
    tenant_id: str
    card_id: Annotated[uuid.UUID, Ref(Card)]


@dataclasses.dataclass
class CardFull:
    id: uuid.UUID
    notes: Annotated[list[Note], Children(Note.card_id)]


def test_a_view_is_refused() -> None:
    for view in (CardFull, FolderFull):
        with pytest.raises(StartupError, match="Encrypted"):
            view_of(view)


class CardCan(Can):
    MINE = "cards:mine"


class Holder(Role):
    can = CardCan.MINE


@rule(CardCan.MINE)
class OwnCards:
    def only(self, user: Caller):
        return Card.owner == user.user_id


@provider
def access() -> Access:
    return Access(roles=[Holder], rules=[OwnCards])


@unit
class Cards:
    db: Db

    @query(allow=CardCan.MINE)
    async def numbers(self) -> list[str]:
        return [card.number for card in await self.db.all(Card)]


async def test_an_app_opens_only_the_callers_rows(sealed) -> None:
    tenant = tenant_name()
    async with tables(sealed, Card, Tag) as db:
        with tenant_of(tenant):
            await db.add(Card(owner="ann", number="1"))
            await db.add(Card(owner="bob", number="2"))
    async with app_on(sealed, Cards, tokens={"ann": Caller(tenant, "ann", ("holder",))}) as api:
        assert (await api.call("Cards.numbers", token="ann")).json == ["1"]
