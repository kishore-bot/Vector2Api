"""The catalog: each model as the Rust runner reads it, and the startup errors of
the model rules that 1.0.0 had (same messages)."""

from typing import Annotated, Literal

import pytest
from models import Project, Task
from vector2.db import Encrypted, Model, NotPersonal, Person, Personal, Ref, key
from vector2.db import encode
from vector2.db.schema import spec_of
from vector2.errors import StartupError
from vector2.fields import MaxLen


def test_task_catalog_entry_matches_the_field_order() -> None:
    ids = encode.Ids()
    ids.of(Task)
    task = ids.catalog()[0][0]
    assert task == (
        "Task",
        "tasks",
        (
            ("id", "int", False, "key", None, None, False, False, None, 0),
            ("project_id", "int", False, None, None, (1, "restrict"), False, False, None, 0),
            ("title", "text", False, None, None, None, False, False, None, 0),
            ("status", "text", False, None, "open", None, False, False, None, 0),
            ("position", "int", False, None, 0, None, False, False, None, 0),
            ("due_on", "date", True, None, None, None, False, False, None, 0),
            ("created", "time", False, "now", None, None, False, False, None, 0),
            ("row_version", "int", False, "version", None, None, False, False, None, 0),
            ("tenant_id", "text", False, None, None, None, False, False, None, 0),
        ),
        0,
        8,
        None,
        7,
        (),
        ((1, 4),),
    )


def test_catalog_closes_over_references_and_indexes_a_text_column() -> None:
    ids = encode.Ids()
    ids.of(Task)
    models = ids.catalog()[0]
    assert [entry[0] for entry in models] == ["Task", "Project"]
    assert models[1] == (
        "Project",
        "projects",
        (
            ("id", "int", False, "key", None, None, False, False, None, 0),
            ("archived", "bool", False, None, False, None, False, False, None, 0),
            ("name", "text", False, None, None, None, False, False, None, 0),
            ("tenant_id", "text", False, None, None, None, False, False, None, 0),
        ),
        0,
        3,
        None,
        None,
        (),
        ((2,),),
    )


def test_a_model_needs_one_key() -> None:
    class NoKey(Model):
        name: str

    with pytest.raises(StartupError, match="needs exactly one key"):
        spec_of(NoKey)


def test_a_tenant_needs_a_non_null_text_column() -> None:
    class Missing(Model, tenant=True):
        id: int = key()

    with pytest.raises(StartupError, match="needs a tenant column tenant_id: str"):
        spec_of(Missing)


def test_the_server_supplies_the_tenant_so_a_default_is_refused() -> None:
    with pytest.raises(StartupError, match="the server supplies the tenant"):

        class Bad(Model, tenant="tenant_id"):
            id: int = key()
            tenant_id: str = "x"


def test_literal_choices_are_refused_until_the_catalog_has_them() -> None:
    class Choice(Model):
        id: int = key()
        state: Literal["open", "done"] = "open"

    with pytest.raises(StartupError, match="Literal choices are not in the catalog yet"):
        spec_of(Choice)


def test_a_limit_of_a_text_is_no_column_rule() -> None:
    class Limited(Model):
        id: int = key()
        name: Annotated[str, MaxLen(80)]

    with pytest.raises(StartupError, match="MaxLen is a column rule for bytes only"):
        spec_of(Limited)


def test_an_encrypted_field_needs_a_text_key() -> None:
    class Sealed(Model):
        id: int = key()
        number: Annotated[str, Encrypted()]

    with pytest.raises(StartupError, match="needs a UUID or str key"):
        spec_of(Sealed)


def test_a_ref_to_a_model_of_another_key_kind_is_refused() -> None:
    class Owner(Model):
        id: str = key()

    class Pet(Model):
        id: int = key()
        owner: Annotated[int, Ref(Owner)]

    with pytest.raises(StartupError, match="but the key of Owner is text"):
        spec_of(Pet)


def test_index_marker_on_a_project_column() -> None:
    assert spec_of(Project).index == (("name",),)


def test_bytes_need_a_size_limit() -> None:
    class Open(Model):
        id: int = key()
        data: bytes

    with pytest.raises(StartupError, match="bytes need one size limit"):
        spec_of(Open)


def test_a_searchable_encrypted_field_gets_a_hash_column_with_an_index() -> None:
    class Holder(Model):
        id: str = key()
        number: Annotated[str, Encrypted(search=True)]

    ids = encode.Ids()
    ids.of(Holder)
    model = ids.catalog()[0][0]
    assert model[2][-1] == ("number_blind", "text", True, None, None, None, False, False, None, 0)
    assert model[8] == ((2,),)


def test_the_name_of_the_hash_column_is_taken() -> None:
    class Clash(Model):
        id: str = key()
        number: Annotated[str, Encrypted(search=True)]
        number_blind: str

    with pytest.raises(StartupError, match="is the hash column"):
        spec_of(Clash)


def test_the_marks_of_personal_data_go_beside_the_catalog() -> None:
    class Card(Model, tenant=True):
        id: int = key()
        tenant_id: str
        owner: Annotated[str | None, Person(erase="blank")] = None
        email: Annotated[str | None, Personal()] = None
        phone: Annotated[str, NotPersonal()] = ""

    ids = encode.Ids()
    ids.of(Card)
    ids.catalog()
    words = {(mark[2], mark[3], mark[4]) for mark in ids.marks()}
    assert words == {("person", "blank", ""), ("personal", "", ""), ("not_personal", "", "")}


def test_two_marks_that_disagree_on_one_field_are_refused() -> None:
    class Card(Model, tenant=True):
        id: int = key()
        tenant_id: str
        owner: Annotated[str, Person(erase="delete"), NotPersonal()] = ""

    with pytest.raises(StartupError, match="keep one"):
        spec_of(Card)
