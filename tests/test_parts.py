"""What the core asks the features, see `vector2.core.parts`."""

import itertools
import subprocess
import sys

import pytest

FEATURES = ("vector2.data", "vector2.jobs", "vector2.events", "vector2.mail", "vector2.webhooks")
ORDER = """
import importlib, sys
for name in sys.argv[1:]:
    importlib.import_module(name)
from vector2.core.parts import parts
print(" ".join(type(part).__name__ for part in parts()))
"""


def order(*features: str) -> list[str]:
    done = subprocess.run([sys.executable, "-c", ORDER, *features], capture_output=True, text=True, check=True)
    return done.stdout.split()


@pytest.mark.parametrize("features", list(itertools.permutations(FEATURES[:3])) + [FEATURES[::-1]])
def test_an_app_starts_in_the_same_order_whatever_it_imports_first(features):
    found = order(*features, *FEATURES)
    assert found == order(*FEATURES)
    assert found[:3] == ["DataPart", "JobsPart", "EventsPart"]


def test_the_core_alone_has_no_parts():
    assert order("vector2.core.graph") == []


CACHED = """
from vector2 import App, cached, query, unit

@unit
class Clock:
    @cached(ttl=60, share="public")
    async def slow(self) -> int:
        return 1

    @query(public=True)
    async def now(self) -> int:
        return await self.slow()

print(*App(Clock, config={})._graph.cached_methods)
"""


def test_the_public_name_loads_the_part_that_binds_it():
    """A plain app has no database and no test helper that would load the data feature."""
    done = subprocess.run([sys.executable, "-c", CACHED], capture_output=True, text=True)
    assert done.stdout.strip() == "Clock.slow", done.stderr[-2000:]
