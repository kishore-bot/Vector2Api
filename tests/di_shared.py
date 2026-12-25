"""Providers for tests/test_injection.py. They live in their own module, so that
the automatic lookup finds them from another module, as it does in a real app."""

from collections.abc import AsyncIterator

from vector2 import provider

LOG: list[str] = []


class Pool:
    def __init__(self, name: str = "main") -> None:
        self.name = name


@provider
async def pool() -> AsyncIterator[Pool]:
    LOG.append("open pool")
    yield Pool()
    LOG.append("close pool")


@provider(name="reports")
def reports() -> Pool:
    return Pool("reports")


class Session:
    def __init__(self, pool: Pool) -> None:
        self.pool = pool


@provider(scope="request")
async def session(pool: Pool) -> AsyncIterator[Session]:
    LOG.append("open session")
    yield Session(pool)
    LOG.append("close session")


@provider
class Policy:
    """A marked class that other modules import by name."""

    def allows(self, amount: int) -> bool:
        return amount <= 500
