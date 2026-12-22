"""The permission check every file transfer runs before it does any work."""

from vector2.core.errors import Forbidden


def require(caller, permission: str) -> None:
    """Raises `Forbidden` unless `caller` holds `permission`. Runs before any connection or read."""
    if permission not in caller.permissions:
        raise Forbidden(f"this needs the {permission} permission")
