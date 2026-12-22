"""Named rule sets: one bundle of operation options, written once and applied
by name. A rule set is plain data. It creates no class, and nothing is inherited."""

from dataclasses import dataclass
from typing import Any

# The options a rule set may hold. Each one is also a keyword of the decorator.
RULE_KEYS = ("allow", "public", "isolation", "idempotent", "essential", "replica")
FLAG_KEYS = ("public", "idempotent", "essential", "replica")


@dataclass(frozen=True, slots=True)
class RuleSet:
    """The options of a rule set, in the order they were written."""

    options: tuple[tuple[str, Any], ...]

    def describe(self) -> str:
        """`allow=admin, isolation=serializable`, as `vector explain` shows it."""
        return ", ".join(f"{name}={value!r}" if isinstance(value, str) else f"{name}={value}"
                         for name, value in self.options)


def rules(**options: Any) -> RuleSet:
    """Makes a rule set: `Admin = rules(allow="admin", isolation="serializable")`.
    Use it as the first argument of `@query`, `@command` or `@stream`. Options
    that the decorator sets itself, such as `path`, stay on the decorator."""
    if not options:
        raise TypeError("a rule set needs at least one option")
    unknown = sorted(set(options) - set(RULE_KEYS))
    if unknown:
        raise TypeError(f"rules() cannot set {', '.join(unknown)}. A rule set holds {', '.join(RULE_KEYS)}.")
    for name in FLAG_KEYS:
        if name in options and not isinstance(options[name], bool):
            raise TypeError(f"{name} in a rule set is True or False, not {options[name]!r}")
    return RuleSet(tuple(options.items()))
