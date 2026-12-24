"""The TCP connection limits as settings: defaults, checks, and the native manifest."""

import pytest

from vector2 import Limits
from vector2.cli import native_build


def test_defaults_are_high_enough_for_sse_and_a_proxy():
    limits = Limits()
    assert limits.tcp_connections == 1_024
    assert limits.tcp_connections_per_address == 256
    assert limits.max_connections == 10_000


@pytest.mark.parametrize("name", ["tcp_connections", "tcp_connections_per_address"])
def test_a_tcp_limit_is_at_least_one(name):
    with pytest.raises(ValueError, match=f"Limits.{name} cannot be 0"):
        Limits(**{name: 0})


def test_the_native_manifest_gets_the_tcp_limits():
    assert "tcp_connections" in native_build._LIMITS
    assert "tcp_connections_per_address" in native_build._LIMITS
