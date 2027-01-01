"""`Sorted()`: a text in the order that people expect, the same on every database.

The declarations run when VECTOR2_TEST_ONLY_DB says the modules are built."""

import os
import re
import uuid
from pathlib import Path
from typing import Annotated

import pytest

from vector2.errors import StartupError
from vector2.fields import MaxLen

if not os.environ.get("VECTOR2_TEST_ONLY_DB"):
    pytest.skip("VECTOR2_TEST_ONLY_DB is not set", allow_module_level=True)

from vector2.db import Encrypted, Model, Ref, Sorted, key  # noqa: E402
from vector2.db import encode, schema  # noqa: E402
from vector2.db.schema import spec_of  # noqa: E402


class Shelf(Model, table="so_shelf"):
    id: int = key()


def declared(**fields):
    """A model with `id` and these fields, made now so each test has its own."""
    notes = {"id": int, **{name: hint for name, hint in fields.items()}}
    return type("Task", (Model,), {"__annotations__": notes, "id": key()})


@pytest.mark.parametrize("hint", [int, uuid.UUID, Annotated[int, Ref(Shelf)], Annotated[bytes, MaxLen(8)]])
def test_only_a_plain_text_is_sorted(hint) -> None:
    with pytest.raises(StartupError, match=r"Sorted\(\) suits a plain str"):
        spec_of(declared(title=Annotated[hint, Sorted()]))


def test_the_key_and_the_tenant_are_not_sorted() -> None:
    class Named(Model):
        id: Annotated[str, Sorted()] = key()

    class Owned(Model, tenant=True):
        id: int = key()
        tenant_id: Annotated[str, Sorted()]

    with pytest.raises(StartupError, match=r"Named.id: Sorted\(\) suits a plain str"):
        spec_of(Named)
    with pytest.raises(StartupError, match=r"Owned.tenant_id: the tenant cannot be Sorted\(\)"):
        spec_of(Owned)


def test_an_encrypted_text_is_not_sorted() -> None:
    with pytest.raises(StartupError) as refused:
        spec_of(declared(secret=Annotated[str, Encrypted(), Sorted()]))
    assert str(refused.value) == (
        "Task.secret is Encrypted() and Sorted(): the order would give the text away. Remove one of them."
    )


def test_the_name_of_the_hidden_column_must_be_free() -> None:
    with pytest.raises(StartupError, match=r"title_sorted1: this name is the sort column of title"):
        spec_of(declared(title=Annotated[str, Sorted()], title_sorted1=str))
    # Without `Sorted()` the name means nothing.
    spec = spec_of(declared(title=str, title_sorted1=str))
    assert [found.sorted for found in spec.fields] == [False, False, False]


def test_the_hidden_column_stands_after_the_fields_of_the_class() -> None:
    class Task(Model, tenant=True, table="so_task"):
        id: int = key()
        tenant_id: str
        title: Annotated[str, Sorted()]
        note: Annotated[str | None, Sorted()] = None

    ids = encode.Ids()
    ids.of(Task)
    entry = ids.catalog()[0][0]
    assert entry[2][4:] == (
        ("title_sorted1", "text", True, "sorted", None, None, False, False, None, 0),
        ("note_sorted1", "text", True, "sorted", None, None, False, False, None, 0),
    )
    # Beside the index of the tenant's own, one for each, the tenant first.
    assert entry[8] == ((1, 4), (1, 5))


def test_python_and_rust_name_the_hidden_column_the_same() -> None:
    rust = Path(__file__).parents[2] / "modules/db/core/src/model.rs"
    found = re.search(r'pub const SORTED: &str = "([^"]*)";', rust.read_text(encoding="utf-8"))
    assert found and found[1] == schema.SORTED
