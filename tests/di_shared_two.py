"""A second provider of Pool, and a unit that sees both. Lives apart from
test_injection.py so that no other test sees the duplicate."""

from di_shared import Pool

from vector2 import provider, unit


@provider
def spare() -> Pool:
    return Pool("spare")


@unit
class Mixed:
    pool: Pool
