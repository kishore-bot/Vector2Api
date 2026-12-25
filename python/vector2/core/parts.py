"""Which parts of the framework an app uses.

The core imports the database, jobs, events, files, storage and mail with
`lazy`, so a part loads only when an app imports something of it. A check such
as "is this class a Model?" must not load the part either: without it, the
answer is no.
"""

import sys


def loaded(module: str) -> bool:
    """Whether the app has loaded this module of the framework, such as `data.model`."""
    return f"vector2.{module}" in sys.modules


def is_class(wanted: object, module: str, name: str) -> bool:
    """Whether `wanted` is that class. It reads names only, so it loads nothing."""
    return getattr(wanted, "__module__", None) == module and getattr(wanted, "__qualname__", None) == name
