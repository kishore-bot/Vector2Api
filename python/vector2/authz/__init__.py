"""Who may do what: roles, rules and stored roles. `authzen.py` asks an outside
policy server instead. The names load on first use, because importing
`StoredRoles` registers its tables."""

import importlib
from typing import TYPE_CHECKING

_LAZY = {
    "SIGNED_IN": "vector2.authz.roles",
    "Access": "vector2.authz.roles",
    "AccessCan": "vector2.authz.roles",
    "Can": "vector2.authz.roles",
    "Cors": "vector2.authz.roles",
    "Role": "vector2.authz.roles",
    "rule": "vector2.authz.roles",
    "AccessEntry": "vector2.authz.stored",
    "RoleInfo": "vector2.authz.stored",
    "StoredRoles": "vector2.authz.stored",
}

__all__ = [
    "SIGNED_IN", "Access", "AccessCan", "AccessEntry", "Can", "Cors", "Role", "RoleInfo", "StoredRoles", "rule",
]


def __getattr__(name: str):
    module = _LAZY.get(name)
    if module is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    value = getattr(importlib.import_module(module), name)
    globals()[name] = value
    return value


if TYPE_CHECKING:
    from vector2.authz.roles import SIGNED_IN, Access, AccessCan, Can, Cors, Role, rule
    from vector2.authz.stored import AccessEntry, RoleInfo, StoredRoles
