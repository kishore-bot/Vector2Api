"""MQTT topic rules and per-tenant prefixes. Every app topic is `vector/<tenant>/<rest>`.

Spec versions: MQTT Version 5.0 (OASIS, 7 March 2019), topic names and filters
(section 4.7): wildcards `+` and `#` are allowed only in filters, `#` must be
last, topic names are case-sensitive and at most 65535 UTF-8 bytes.

A tenant name cannot contain `/`, `+`, `#` or spaces, so a tenant can never
write into another tenant's prefix or subscribe outside its own.
"""

import re

from vector2.core.errors import Invalid

ROOT = "vector"
MAX_TOPIC_BYTES = 1024
MAX_LEVELS = 16
_TENANT = re.compile(r"^[a-z0-9][a-z0-9-]{0,62}$")


def check_tenant(tenant: object) -> str:
    if not isinstance(tenant, str) or not _TENANT.match(tenant):
        raise Invalid("tenant must be lower-case letters, digits and -, up to 63 characters")
    return tenant


def check_name(rest: object) -> str:
    """The part of a topic after the tenant prefix. It is a topic name: no wildcards."""
    if not isinstance(rest, str) or not rest or len(rest.encode()) > MAX_TOPIC_BYTES:
        raise Invalid(f"topic must be 1 to {MAX_TOPIC_BYTES} bytes")
    if "+" in rest or "#" in rest or "\x00" in rest:
        raise Invalid("a topic name cannot contain +, # or NUL. Wildcards are only for subscriptions")
    if len(rest.split("/")) > MAX_LEVELS or rest.startswith("/") or rest.endswith("/") or "//" in rest:
        raise Invalid(f"topic needs up to {MAX_LEVELS} levels with no empty level")
    return rest


def prefix(tenant: str) -> str:
    return f"{ROOT}/{check_tenant(tenant)}/"


def full_topic(tenant: str, rest: str) -> str:
    return prefix(tenant) + check_name(rest)


def subscription(tenant: str) -> str:
    """The one filter a tenant's bridge subscribes to: everything under its prefix."""
    return prefix(tenant) + "#"


def tenant_of(topic: str) -> tuple[str, str] | None:
    """Split a received topic into (tenant, rest). None when it is outside the app's prefix."""
    parts = topic.split("/", 2)
    if len(parts) != 3 or parts[0] != ROOT:
        return None
    if not _TENANT.match(parts[1]) or not parts[2]:
        return None
    return parts[1], parts[2]


def matches(topic_filter: str, topic: str) -> bool:
    """MQTT 5 section 4.7 matching of a filter against a topic name."""
    f_levels, t_levels = topic_filter.split("/"), topic.split("/")
    for index, level in enumerate(f_levels):
        if level == "#":
            return index == len(f_levels) - 1
        if index >= len(t_levels):
            return False
        if level != "+" and level != t_levels[index]:
            return False
    return len(f_levels) == len(t_levels)
