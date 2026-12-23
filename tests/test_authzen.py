"""AuthZEN policy decisions: https and allowlist rules, fail-closed behavior, caching."""

import asyncio
import json
import socket
from dataclasses import dataclass

import pytest

from vector2.authz.authzen import PATH, PolicyClient
from vector2.core.errors import Forbidden, StartupError
from vector2.core.unit import Caller
from vector2.web.client import Client, OutboundError, Response
from vector2.core.osfs import selector_loop_factory

PDP = "https://pdp.example.test"


def _resolve(host, port, type=None):
    return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("93.184.216.34", port))]


@dataclass
class Fake:
    """A transport that records calls and answers with a fixed reply or error."""

    reply: Response | None = None
    error: BaseException | None = None
    calls: list = None

    def __post_init__(self):
        self.calls = []

    def __call__(self, target, method, headers, body, timeout, max_bytes):
        self.calls.append((target, method, dict(headers), body))
        if self.error is not None:
            raise self.error
        return self.reply


def _ok(decision):
    return Response(200, {}, json.dumps({"decision": decision}).encode())


def _policy(transport, *, ttl=5.0, clock=None, cache_size=1024):
    client = Client(transport=transport, resolve=_resolve, retries=0, sleep=_no_sleep)
    return PolicyClient(PDP, allowlist=["pdp.example.test"], client=client, ttl=ttl,
                        cache_size=cache_size, clock=clock or (lambda: 0.0))


async def _no_sleep(seconds):
    return None


def _decide(policy, **changes):
    fields = dict(subject_type="user", subject_id="u1", action="orders:read",
                  resource_type="order", resource_id="o1")
    fields.update(changes)
    return asyncio.run(policy.decide(**fields), loop_factory=selector_loop_factory())


def test_endpoint_must_be_https_and_allowlisted():
    with pytest.raises(StartupError):
        PolicyClient("http://pdp.example.test", allowlist=["pdp.example.test"])
    with pytest.raises(StartupError):
        PolicyClient("https://pdp.example.test?x=1", allowlist=["pdp.example.test"])
    with pytest.raises(StartupError):
        PolicyClient("https://user:secret@pdp.example.test", allowlist=["pdp.example.test"])
    with pytest.raises(StartupError):
        PolicyClient(PDP, allowlist=["other.example.test"])
    with pytest.raises(StartupError):
        PolicyClient(PDP, allowlist=["pdp.example.test"], ttl=61)


def test_true_and_false_decisions_use_the_access_evaluation_body():
    fake = Fake(reply=_ok(True))
    policy = _policy(fake)
    assert _decide(policy) is True
    target, method, headers, body = fake.calls[0]
    assert method == "POST"
    assert target.path == PATH
    assert json.loads(body) == {
        "subject": {"type": "user", "id": "u1"},
        "action": {"name": "orders:read"},
        "resource": {"type": "order", "id": "o1"},
        "context": {},
    }
    fake_no = Fake(reply=_ok(False))
    assert _decide(_policy(fake_no)) is False


def test_timeouts_and_network_errors_deny():
    assert _decide(_policy(Fake(error=TimeoutError("slow")))) is False
    assert _decide(_policy(Fake(error=OSError("refused")))) is False


def test_non_200_bad_json_and_non_boolean_decisions_deny():
    assert _decide(_policy(Fake(reply=Response(500, {}, b"{}")))) is False
    assert _decide(_policy(Fake(reply=Response(200, {}, b"not json")))) is False
    assert _decide(_policy(Fake(reply=Response(200, {}, b'{"decision": "true"}')))) is False
    assert _decide(_policy(Fake(reply=Response(200, {}, b'{"decision": 1}')))) is False
    assert _decide(_policy(Fake(reply=Response(200, {}, b'["decision"]')))) is False


def test_invalid_input_denies_without_calling_the_policy_point():
    fake = Fake(reply=_ok(True))
    assert _decide(_policy(fake), subject_id="") is False
    assert _decide(_policy(fake), action="x" * 300) is False
    assert fake.calls == []


def test_decisions_are_cached_until_the_ttl_ends():
    now = [0.0]
    fake = Fake(reply=_ok(True))
    policy = _policy(fake, ttl=5.0, clock=lambda: now[0])
    assert _decide(policy) is True
    assert _decide(policy) is True
    assert len(fake.calls) == 1
    now[0] = 6.0
    assert _decide(policy) is True
    assert len(fake.calls) == 2


def test_failures_are_not_cached():
    fake = Fake(error=TimeoutError("slow"))
    policy = _policy(fake)
    assert _decide(policy) is False
    fake.error = None
    fake.reply = _ok(True)
    assert _decide(policy) is True
    assert len(fake.calls) == 2


def test_cache_is_bounded():
    fake = Fake(reply=_ok(True))
    policy = _policy(fake, cache_size=2)
    for resource in ("a", "b", "c"):
        _decide(policy, resource_id=resource)
    _decide(policy, resource_id="a")
    assert len(fake.calls) == 4


def test_zero_ttl_turns_the_cache_off():
    fake = Fake(reply=_ok(True))
    policy = _policy(fake, ttl=0)
    _decide(policy)
    _decide(policy)
    assert len(fake.calls) == 2


def test_permit_needs_the_local_permission_before_asking_the_policy_point():
    fake = Fake(reply=_ok(True))
    policy = _policy(fake)
    caller = Caller("acme", "u1", ("orders:read",))
    assert asyncio.run(policy.permit(caller, "orders:write", resource_type="order", resource_id="o1"), loop_factory=selector_loop_factory()) is False
    assert asyncio.run(policy.permit(None, "orders:read", resource_type="order", resource_id="o1"), loop_factory=selector_loop_factory()) is False
    assert fake.calls == []
    assert asyncio.run(policy.permit(caller, "orders:read", resource_type="order", resource_id="o1"), loop_factory=selector_loop_factory()) is True
    _, _, _, body = fake.calls[0]
    assert json.loads(body)["context"] == {"tenant": "acme"}


def test_require_raises_forbidden_when_the_policy_denies():
    policy = _policy(Fake(reply=_ok(False)))
    caller = Caller("acme", "u1", ("orders:read",))
    with pytest.raises(Forbidden):
        asyncio.run(policy.require(caller, "orders:read", resource_type="order", resource_id="o1"), loop_factory=selector_loop_factory())


def test_require_raises_forbidden_when_the_policy_point_is_down():
    policy = _policy(Fake(error=OutboundError("down")))
    caller = Caller("acme", "u1", ("orders:read",))
    with pytest.raises(Forbidden):
        asyncio.run(policy.require(caller, "orders:read", resource_type="order", resource_id="o1"), loop_factory=selector_loop_factory())
