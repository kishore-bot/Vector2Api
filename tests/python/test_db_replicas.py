"""Replica declarations and the read-only proof for Python database calls."""

from types import SimpleNamespace

import pytest

from vector2.db import db, steps
from vector2.db.context import Scope, read_only_chain
from vector2.db.decorator import DECLARED_ATTR
from vector2.db.load import prepare
from vector2.errors import StartupError


def test_replica_opt_in_needs_a_read_only_path():
    assert read_only_chain(Scope(False, parent=Scope(False)))
    assert not read_only_chain(None)
    assert not read_only_chain(Scope(True))
    assert not read_only_chain(Scope(False, parent=Scope(True)))
    assert not read_only_chain(Scope(False, parent=Scope(None)))
    assert not read_only_chain(Scope(False, open=False))
    assert not read_only_chain(Scope(False, transactions={"": 1}))


def test_replica_write_is_refused_before_loading_database():
    class Repo:
        @db(replica=True)
        def add_one(self) -> None:
            pass

    method = getattr(Repo.add_one, DECLARED_ATTR)
    method.plan = SimpleNamespace(writes=True)
    with pytest.raises(StartupError, match="uncached read-only"):
        prepare((Repo,))

def test_replica_row_lock_is_refused_before_loading_database():
    class Repo:
        @db(replica=True)
        def locked(self) -> None:
            pass

    method = getattr(Repo.locked, DECLARED_ATTR)
    method.plan = SimpleNamespace(writes=False, steps=(steps.Get(None, None, True),))
    with pytest.raises(StartupError, match="uncached read-only"):
        prepare((Repo,))
