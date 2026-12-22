"""The test command provisions and removes its own PostgreSQL clusters."""

import os
from pathlib import Path

import pytest

from vector2.cli.test_database import isolated_database
from vector2.config.settings import Config
from vector2.core.errors import CliError
from vector2.data.db import open_db


async def test_isolated_cluster_is_private_and_removed_on_failure(monkeypatch):
    if os.environ.get("VECTOR_TEST_POSTGRES") == "skip":
        pytest.skip("VECTOR_TEST_POSTGRES=skip: no PostgreSQL on this machine")
    monkeypatch.setenv("PGHOSTADDR", "192.0.2.1")
    monkeypatch.setenv("PGSERVICE", "unrelated")
    with pytest.raises(RuntimeError, match="scenario failed"):
        with isolated_database() as settings:
            first = Path(settings["host"])
            assert first.stat().st_mode & 0o777 == 0o700
            async with open_db(Config({"database": settings}).database) as db:
                rows, _ = await db._run("SHOW listen_addresses", [])
                assert rows == [{"listen_addresses": ""}]
                await db._run("CREATE TABLE marker (id integer)", [])
            with isolated_database() as other:
                second = Path(other["host"])
                assert first != second
                async with open_db(Config({"database": other}).database) as db:
                    rows, _ = await db._run("SELECT to_regclass('marker') IS NULL AS clean", [])
                    assert rows == [{"clean": True}]
            assert not second.exists()
            raise RuntimeError("scenario failed")
    assert not first.exists()


def test_missing_postgres_binaries_fail_with_setup_help(monkeypatch):
    monkeypatch.delenv("VECTOR_TEST_PG", raising=False)
    monkeypatch.setenv("PATH", "")
    with pytest.raises(CliError, match="E_TEST_DATABASE: .*VECTOR_TEST_PG"):
        with isolated_database():
            pytest.fail("an isolated database requires PostgreSQL binaries")
