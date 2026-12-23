"""An app that uses no mail, no cache and no cloud storage does not load them.

Each module costs memory in every worker for as long as it runs (P47 rule on
peak RSS), so the optional parts load only when an app asks for them.
"""

import subprocess
import sys

UNUSED = (
    "email",  # mail and versioned Sunset headers
    "pickle",  # the query cache
    "tempfile",  # migrations and cloud storage uploads
    "uvloop",  # the event loop, chosen when the app runs
    "vector2.data.cache",
    "vector2.mail.message",
    "vector2.mail.send",
    "vector2.storage.azure",
    "vector2.storage.gcs",
    "vector2.storage.s3",
)

APP = """
import sys
from vector2 import App, Caller, query, unit

@unit(path="/v1/orders")
class Orders:
    @query(path="/")
    async def recent(self, caller: Caller) -> list[int]:
        return [1]

App(Orders, tokens={"t": Caller("blue")}, config={})
print(" ".join(sorted(name for name in sys.modules if name in set(sys.argv[1:]))))
"""


def test_a_plain_app_leaves_optional_parts_unloaded():
    found = subprocess.run(
        [sys.executable, "-c", APP, *UNUSED], capture_output=True, text=True, check=True
    ).stdout.split()
    assert found == []


def test_the_mailer_and_cache_still_load_on_use():
    from vector2.core.graph import _is_class
    from vector2.data.db import QueryCache  # noqa: F401, reifies the lazy import
    from vector2.mail import Mailer

    assert _is_class(Mailer, "vector2.mail.send", "Mailer")
    assert not _is_class(int, "vector2.mail.send", "Mailer")
    assert "vector2.data.cache" in sys.modules
