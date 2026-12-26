"""Private pytest launcher for the project's dev test process."""

import asyncio
import json
import os
import sys
import tomllib

from vector2 import _native
from vector2.api.load import folder_of, load_app
from vector2.config.settings import FILE, Config, _test_database
from vector2.core import osfs
from vector2.core.errors import CliError


async def _prepare(target):
    from vector2.data.db import open_db
    from vector2.data.migrate import run
    from vector2.data.migrate.catalog import KEYS_TABLE, discover
    from vector2.data.migrate.history import read

    folder = folder_of(target)
    app = load_app(target)
    isolated = _test_database.get()
    if isolated is None or app._config.database is not isolated:
        raise CliError("The app must use Vector's isolated dev database.")
    if read(folder / "migrations"):
        review = await run(app, folder, "inspect")
        _, marker, digest = review.rpartition("--approve ")
        if not marker or len(digest) != 64:
            raise CliError("Review the project's migration history.")
        await run(app, folder, "apply", approve=digest)
    else:
        models = discover(folder)
        async with open_db(isolated, folder) as db, db.transaction():
            await db._run(KEYS_TABLE, [])
            await db.create_tables(*models)


def follow_the_loop_setting(target) -> None:
    """@scenario and the app's tests run on `[server] loop` of the dev flavor,
    unless VECTOR_LOOP is set. A file that cannot be read changes nothing."""
    if os.environ.get(osfs.LOOP_VARIABLE):
        return
    try:
        with (folder_of(target) / FILE).open("rb") as file:
            data = tomllib.load(file)
        server = {**data.get("server", {}), **data.get("flavors", {}).get("dev", {}).get("server", {})}
    except (OSError, ValueError, AttributeError, TypeError):
        return
    if server.get("loop") in osfs.LOOPS:
        os.environ[osfs.LOOP_VARIABLE] = server["loop"]


def main():
    descriptor, parent, target, *options = sys.argv[1:]
    _native.end_with_parent()
    # Windows: a venv's python.exe starts the real Python, so the parent is not ours.
    if not osfs.WINDOWS and os.getppid() != int(parent):
        return 1
    follow_the_loop_setting(target)
    sys.path.insert(0, os.getcwd())
    fd = int(descriptor)
    fuzz = bool(options and options[0] == "--vector-fuzz")
    if fd < 0:
        if fuzz:
            return 1
        import pytest

        return pytest.main(options)
    try:
        with os.fdopen(fd, "rb") as stream:
            settings = json.loads(stream.read(4097))
        database = Config({"database": settings}, flavor="dev").database
        token = _test_database.set(database)
        os.environ["_VECTOR_TEST_ISOLATED"] = "1"
        try:
            asyncio.run(_prepare(target), loop_factory=osfs.selector_loop_factory())
        except BaseException:
            _test_database.reset(token)
            raise
    except Exception:
        print("Cannot prepare the isolated test database. Check the app and migration history.", file=sys.stderr)
        return 1
    try:
        if fuzz:
            from vector2.cli.fuzz import check_app

            try:
                return asyncio.run(check_app(load_app(target), int(options[1])),
                                   loop_factory=osfs.selector_loop_factory())
            except CliError as error:
                print(f"Cannot run OpenAPI tests: {error}", file=sys.stderr)
                return 1
        import pytest

        return pytest.main(options)
    finally:
        _test_database.reset(token)


if __name__ == "__main__":
    sys.exit(main())
