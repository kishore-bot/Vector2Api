"""`@command(lock=...)`: of all commands with one name and one tenant, one runs at a
time. The database module takes the lock with the first statement of the command's
transaction and holds it until the commit or rollback; this only names it."""

from collections.abc import Callable, Iterable

from vector2.db import context
from vector2.db.load import databases
from vector2.errors import StartupError


def check(commands: Iterable[tuple[int, str, tuple[type, ...]]], refusal: Callable[[str], str | None]) -> None:
    """Each command needs one database that has such a lock. `commands` as for
    `once`; `refusal(entry)` says why the database of an entry has none."""
    for _number, name, classes in commands:
        entries = databases(classes)
        if len(entries) != 1:
            found = ", ".join(f"[db.{entry}]" if entry else "[db]" for entry in entries) or "none"
            raise StartupError(
                f"vector2: {name} has lock=, which is held by the transaction of the command, so the command "
                f"needs exactly one database. It reaches {found}. Keep its @db functions in one database, "
                "or remove lock=."
            )
        if (why := refusal(entries[0])) is not None:
            raise StartupError(f"vector2: {name} has lock=, but {why}.")


def scope(name: str) -> None:
    """Names the lock of the command that runs here."""
    context.current.get().lock_name = name
