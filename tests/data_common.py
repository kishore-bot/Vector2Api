"""What the tests of the data features share: tables once per database, and an app on the target."""

import contextlib
import dataclasses
from collections.abc import AsyncIterator
from typing import Any

from test_one_orm import Target
from vector2 import App
from vector2.config.settings import _test_database
from vector2.data.model import meta_of
from vector2.testing import TestApp

_made: set[tuple] = set()


def _drop_mysql(target: Target, models: tuple) -> None:
    import pymysql

    settings = target.settings
    connection = pymysql.connect(
        host=settings.host, port=settings.port, user=settings.user,
        password=settings.password.reveal() if settings.password else "",
        database=settings.name, autocommit=True,
    )
    try:
        with connection.cursor() as cursor:
            cursor.execute("SET FOREIGN_KEY_CHECKS = 0")
            for model in models:
                cursor.execute(f"DROP TABLE IF EXISTS `{meta_of(model).table}`")
    finally:
        connection.close()


@contextlib.asynccontextmanager
async def tables(target: Target, *models: type) -> AsyncIterator[Any]:
    """The open database, with these tables. MySQL, MongoDB and Neo4j keep them between tests."""
    async with target.open() as db:
        marker = (target.kind, target.name, models)
        if marker not in _made:
            if target.kind == "mysql":
                _drop_mysql(target, models)
            await db.create_tables(*models)
            _made.add(marker)
        yield db


@contextlib.asynccontextmanager
async def app_on(target: Target, unit: type, **options: Any) -> AsyncIterator[TestApp]:
    """A running app of this unit whose database is the target."""
    settings = target.settings
    if target.kind == "sqlite":
        # The app looks for a relative file next to its own vector.toml.
        settings = dataclasses.replace(settings, name=str(target.folder / settings.name))
    token = _test_database.set(settings)
    try:
        async with TestApp(App(unit, **options)) as test:
            yield test
    finally:
        _test_database.reset(token)
