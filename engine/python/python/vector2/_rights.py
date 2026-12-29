"""For whom a `@db` call runs: the rule sets of `only` and the caller they count
for. The engine says it for every way into the app and the database module reads
it. Where nobody said, a ruled read is an error, never every row."""

import contextlib
import contextvars
import dataclasses


@dataclasses.dataclass(frozen=True, slots=True)
class Rights:
    """An empty `sets` says on purpose that no rule counts. `refuse` is set where
    there is no caller to ask: it says so, and only models without a rule work."""

    sets: tuple[int, ...]
    user: str | None
    permissions: tuple[str, ...]
    refuse: str | None = None


# True when a database has audited models: the engine then says the caller of each
# request also in an app without rules. Read once, when the server is made.
audited = [False]

# The app's own work: start and stop hooks, and the providers of the app.
OWN = Rights((), None, ())

# A list with the rights of what runs here, emptied when that ends, so that a task
# which it left behind has none.
current: contextvars.ContextVar[list[Rights | None] | None] = contextvars.ContextVar("vector2_rights", default=None)


def held() -> Rights | None:
    box = current.get()
    return None if box is None else box[0]


def no_caller(method: str) -> Rights:
    """The rights of a `@state` run, which is computed once for many readers."""
    return Rights((), None, (), (
        f"a @db function failed in @state {method}. A @state has no caller, so it can read only models "
        "without a rule with only (the log names the function): read ruled rows in a @query with allow=, "
        "or take only out of the rule"
    ))


class Owner:
    """The app's own time where one `with` cannot span it."""

    def __init__(self) -> None:
        self._box: list[Rights | None] = [None]
        self._before: list[Rights | None] | None = None

    def begin(self) -> None:
        self._before = current.get()
        self._box = [OWN]
        # `set`, not a token: the end of the app may run in another context.
        current.set(self._box)

    def end(self) -> None:
        self._box[0] = None
        current.set(self._before)


@contextlib.contextmanager
def owned():
    """The app's own work, for exactly the block."""
    owner = Owner()
    owner.begin()
    try:
        yield
    finally:
        owner.end()
