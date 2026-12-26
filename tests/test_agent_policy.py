"""Exercise the agent role, access level and execution flag matrix."""

from dataclasses import FrozenInstanceError

import pytest

from vector2.devtools.guard.policy import LEVELS, ROLES, Policy


READ_CAPABILITIES = {
    "project_map", "explain", "inspect_unit", "explain_contract",
    "check_architecture", "security_scan", "inspect_config",
    "find_code", "who_uses", "decisions", "check_code",
    "architecture", "contracts", "schemas", "docs",
    "explain_project", "review_change",
}


def test_policy_options_and_defaults():
    assert ROLES == ("coding", "security", "performance", "release")
    assert LEVELS == ("read", "execute", "write")
    assert Policy() == Policy("coding", "read", False, False)


@pytest.mark.parametrize("role", ROLES)
@pytest.mark.parametrize("level", (None, *LEVELS))
@pytest.mark.parametrize("allow_tests", (False, True))
@pytest.mark.parametrize("allow_db_doctor", (False, True))
def test_role_level_and_flag_matrix(role, level, allow_tests, allow_db_doctor):
    policy = Policy(role, level, allow_tests, allow_db_doctor)
    assert policy.level == (level or ("execute" if allow_tests or allow_db_doctor else "read"))
    assert all(policy.allows(name) for name in READ_CAPABILITIES)
    can_execute = level in ("execute", "write") or level is None
    database_role = role in ("coding", "performance")
    assert policy.allows("run_tests") is (can_execute and allow_tests)
    assert policy.allows("check_database") is (can_execute and allow_db_doctor and database_role)
    assert policy.allows("create_unit") is (level == "write" and role == "coding")


@pytest.mark.parametrize("name", (
    "", "Project_map", "read_source", "read_secrets", "read_env", "read_database_records",
    "inspect_runtime", "analyze_trace", "read_logs", "read_production", "prepare_commit",
    "modify_operation", "run_command", None, [],
))
def test_unknown_capabilities_are_denied_at_maximum_access(name):
    assert not Policy("coding", "write", True, True).allows(name)


@pytest.mark.parametrize("settings", (
    {"role": "admin"}, {"role": []}, {"level": "admin"}, {"level": False},
    {"allow_tests": "true"}, {"allow_tests": 1},
    {"allow_db_doctor": "true"}, {"allow_db_doctor": 1},
))
def test_invalid_operator_settings_raise_value_error(settings):
    with pytest.raises(ValueError):
        Policy(**settings)


@pytest.mark.parametrize(("field", "value"), (
    ("role", "security"), ("level", "write"), ("allow_tests", True), ("allow_db_doctor", True),
))
def test_operator_settings_are_immutable(field, value):
    with pytest.raises(FrozenInstanceError):
        setattr(Policy(), field, value)
