"""Feature flags: vector.toml defaults, percentages, overrides, the change log, flag()."""

import asyncio

import pytest

from vector2.config.flags import Flags, bucket, flag, parse, use
from vector2.config.settings import Config
from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import Caller
from vector2.data import batch
from vector2.core.osfs import selector_loop_factory


class Req:
    def __init__(self, caller):
        self.caller = caller


@pytest.fixture(autouse=True)
def no_active_flags():
    yield
    use(None)


def test_parse_accepts_bool_and_percent_and_rejects_the_rest():
    assert parse({"new_search": True, "beta": 25, "off": 0}) == {"new_search": True, "beta": 25, "off": 0}
    for name in ("Bad", "1abc", "has-dash", "a" * 65):
        with pytest.raises(StartupError, match="lower case"):
            parse({name: True})
    for value in (101, -1, 1.5, "yes", None, 2.0):
        with pytest.raises(StartupError, match="true, false or a whole percent"):
            parse({"beta": value})


def test_defaults_and_unknown_flag():
    flags = Flags({"on": True, "off": False})
    assert flags.check("on") is True
    assert flags.check("off") is False
    with pytest.raises(Invalid, match="no flag 'typo'"):
        flags.check("typo")


def test_percent_is_stable_for_one_user_and_spread_over_many():
    flags = Flags({"beta": 25})
    first = [flags.check("beta", user_id=f"user-{n}") for n in range(2000)]
    again = [flags.check("beta", user_id=f"user-{n}") for n in range(2000)]
    assert first == again
    share = sum(first) / len(first)
    assert 0.20 < share < 0.30


def test_percent_zero_and_hundred_and_no_user():
    flags = Flags({"none": 0, "all": 100, "beta": 50})
    assert not any(flags.check("none", user_id=f"u{n}") for n in range(50))
    assert all(flags.check("all", user_id=f"u{n}") for n in range(50))
    assert flags.check("beta") is False  # without a user id a percentage is off


def test_bucket_is_fixed_per_flag_and_user_and_in_range():
    assert bucket("beta", "member-1") == bucket("beta", "member-1")
    assert 0 <= bucket("beta", "member-1") < 100


def test_user_override_beats_tenant_which_beats_default():
    changes = []
    flags = Flags({"beta": False}, on_change=changes.append)
    flags.set("beta", "tenant", "acme", True, actor="admin-1")
    assert flags.check("beta", tenant="acme") is True
    assert flags.check("beta", tenant="other") is False
    flags.set("beta", "user", "member-1", False, actor="admin-1")
    assert flags.check("beta", user_id="member-1", tenant="acme") is False
    assert flags.check("beta", user_id="member-2", tenant="acme") is True
    flags.clear("beta", "user", "member-1", actor="admin-1")
    assert flags.check("beta", user_id="member-1", tenant="acme") is True
    assert [change["action"] for change in changes] == ["flag.set", "flag.set", "flag.clear"]


def test_every_change_names_who_made_it():
    changes = []
    flags = Flags({"beta": 10}, on_change=changes.append)
    flags.set("beta", "tenant", "acme", 100, actor="admin-1")
    assert changes == [{
        "action": "flag.set", "flag": "beta", "scope": "tenant", "target": "acme",
        "value": 100, "actor": "admin-1",
    }]


@pytest.mark.parametrize("args", [
    ("typo", "tenant", "acme", True),
    ("beta", "country", "acme", True),
    ("beta", "tenant", "", True),
    ("beta", "tenant", "acme", 150),
    ("beta", "tenant", "acme", "yes"),
])
def test_invalid_overrides_are_refused(args):
    flags = Flags({"beta": 10})
    with pytest.raises(Invalid):
        flags.set(*args, actor="admin-1")


def test_flag_reads_the_current_request_caller(monkeypatch):
    flags = Flags({"beta": 100})
    flags.set("beta", "tenant", "acme", False, actor="admin-1")
    use(flags)
    monkeypatch.setattr(batch, "request", lambda: Req(Caller(tenant="acme", user_id="member-1")))
    assert asyncio.run(flag("beta"), loop_factory=selector_loop_factory()) is False
    monkeypatch.setattr(batch, "request", lambda: Req(Caller(tenant="other", user_id="member-1")))
    assert asyncio.run(flag("beta"), loop_factory=selector_loop_factory()) is True
    monkeypatch.setattr(batch, "request", lambda: None)
    assert asyncio.run(flag("beta"), loop_factory=selector_loop_factory()) is True  # no caller: 100 is on for everyone, including public calls


def test_flag_without_setup_says_how_to_fix_it():
    use(None)
    with pytest.raises(StartupError, match="flags.use"):
        asyncio.run(flag("beta"), loop_factory=selector_loop_factory())


def test_config_raw_reads_flags_and_counts_as_used():
    config = Config({"flags": {"new_search": True, "beta": 25}})
    values = config.raw("flags")
    assert values == {"new_search": True, "beta": 25}
    config.refuse_unused()  # does not raise: the section is in use
    assert Flags(values).check("new_search") is True


def test_per_flavor_values_replace_the_defaults():
    source = {"flags": {"beta": 25}, "flavors": {"release": {"flags": {"beta": 0}}}}
    assert Config(source, flavor="release").raw("flags") == {"beta": 0}
    assert Config(source, flavor="dev").raw("flags") == {"beta": 25}


def test_zero_and_hundred_are_absolute_even_without_a_user():
    flags = Flags({"never": 0, "always": 100})
    assert flags.check("never") is False
    assert flags.check("always") is True
