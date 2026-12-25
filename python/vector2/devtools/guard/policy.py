"""Operator-selected permissions for one local agent session."""

from dataclasses import dataclass


ROLES = ("coding", "security", "performance", "release")
LEVELS = ("read", "execute", "write")

_READ_CAPABILITIES = frozenset({
    "project_map", "explain", "inspect_unit", "explain_contract",
    "check_architecture", "security_scan", "inspect_config",
    "find_code", "who_uses", "decisions", "check_code",
    "architecture", "contracts", "schemas", "docs",
    "explain_project", "review_change",
})


@dataclass(frozen=True, slots=True)
class Policy:
    """Validate the local operator's settings and fix the session's access level."""

    role: str = "coding"
    level: str | None = None
    allow_tests: bool = False
    allow_db_doctor: bool = False

    def __post_init__(self) -> None:
        if type(self.role) is not str or self.role not in ROLES:
            raise ValueError("Choose an agent role from coding, security, performance or release.")
        if self.level is not None and (type(self.level) is not str or self.level not in LEVELS):
            raise ValueError("Choose an agent access level from read, execute or write.")
        if type(self.allow_tests) is not bool or type(self.allow_db_doctor) is not bool:
            raise ValueError("Set each agent execution flag to a boolean.")
        if self.level is None:
            level = "execute" if self.allow_tests or self.allow_db_doctor else "read"
            object.__setattr__(self, "level", level)

    def allows(self, name: str) -> bool:
        """Check a tool, resource key or prompt name against the session policy."""
        if type(name) is not str:
            return False
        if name in _READ_CAPABILITIES:
            return True
        if self.level == "read":
            return False
        if name == "call_operation":
            return True
        if name == "run_tests":
            return self.allow_tests
        if name == "check_database":
            return self.allow_db_doctor and self.role in {"coding", "performance"}
        return name in {"create_unit", "propose_change"} and self.role == "coding" and self.level == "write"
