"""The catalog: each model as the Rust runner reads it, and the startup errors of
the model rules that 1.0.0 had (same messages)."""

from typing import Annotated, Literal

import pytest
from models import Project, Task
from vector2.db import Encrypted, Model, Ref, key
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
            ("id", "int", False, "key", None, None, False, False),
            ("project_id", "int", False, None, None, (1, "restrict"), False, False),
            ("title", "text", False, None, None, None, False, False),
            ("status", "text", False, None, "open", None, False, False),
            ("position", "int", False, None, 0, None, False, False),
            ("due_on", "date", True, None, None, None, False, False),
            ("created", "time", False, "now", None, None, False, False),
            ("row_version", "int", False, "version", None, None, False, False),
            ("tenant_id", "text", False, None, None, None, False, False),
        ),
        0,
        8,
        None,
        7,
        (),
        ((1,), (1, 4)),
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
            ("id", "int", False, "key", None, None, False, False),
            ("archived", "bool", False, None, False, None, False, False),
            ("name", "text", False, None, None, None, False, False),
            ("tenant_id", "text", False, None, None, None, False, False),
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


def test_a_limit_is_refused_until_the_catalog_has_it() -> None:
    class Limited(Model):
        id: int = key()
        name: Annotated[str, MaxLen(80)]

    with pytest.raises(StartupError, match="is not a column rule in the catalog yet"):
        spec_of(Limited)


def test_an_encrypted_field_needs_a_text_key() -> None:
    class Sealed(Model):
        id: int = key()
        number: Annotated[str, Encrypted()]

    with pytest.raises(StartupError, match="encrypted fields are not available yet"):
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
    assert spec_of(Project).index == ((2,),)
