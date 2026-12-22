"""Signed cookie sessions and CSRF tokens: tampering, expiry, key rotation."""

import base64
import json

import pytest

from vector2.core.errors import Invalid
from vector2.web import sessions
from vector2.web.sessions import Sessions

KEY = b"k" * 32
OLD = b"o" * 32


class Clock:
    def __init__(self, now=1_000_000.0):
        self.now = now

    def __call__(self):
        return self.now


def make(key=KEY, previous=None, clock=None, max_age=3600):
    return Sessions(key, previous=previous, max_age=max_age, clock=clock or Clock())


def forge(key: bytes, body: dict) -> str:
    """A token signed with `key`, for the tests that need a valid signature on odd data."""
    payload = base64.urlsafe_b64encode(json.dumps(body).encode()).rstrip(b"=").decode()
    return f"{payload}.{make()._sign(key, payload)}"


def test_data_round_trips():
    sealed = make().seal({"user": "u1", "id": "abc"})
    assert make().open(sealed) == {"user": "u1", "id": "abc"}


def test_a_changed_payload_is_refused():
    sealed = make().seal({"user": "u1"})
    payload, _, signature = sealed.partition(".")
    changed = base64.urlsafe_b64encode(json.dumps({"d": {"user": "admin"}, "exp": 2_000_000_000})
                                       .encode()).rstrip(b"=").decode()
    assert make().open(f"{changed}.{signature}") is None
    assert make().open(f"{payload}.AAAA") is None


def test_a_wrong_key_is_refused():
    sealed = make(key=b"x" * 32).seal({"user": "u1"})
    assert make().open(sealed) is None


def test_an_expired_session_is_refused():
    clock = Clock()
    sealed = make(clock=clock, max_age=3600).seal({"user": "u1"})
    clock.now += 3601
    assert make(clock=clock).open(sealed) is None


def test_a_session_with_a_valid_signature_but_no_expiry_is_refused():
    token = forge(KEY, {"d": {"user": "u1"}})
    assert make().open(token) is None


def test_a_session_with_a_boolean_expiry_is_refused():
    token = forge(KEY, {"d": {"user": "u1"}, "exp": True})
    assert make().open(token) is None


@pytest.mark.parametrize("junk", [
    None, "", "no-dot", "a.b.c", "é.é", "x" * 5000, "a.", ".b", "%%%.%%%",
])
def test_junk_cookies_are_refused_without_error(junk):
    assert make().open(junk) is None


def test_a_session_key_that_rotated_out_is_still_accepted_during_rotation():
    old_token = make(key=OLD).seal({"user": "u1"})
    assert make(key=KEY, previous=OLD).open(old_token) == {"user": "u1"}
    assert make(key=KEY).open(old_token) is None


def test_new_cookies_are_signed_with_the_new_key():
    token = make(key=KEY, previous=OLD).seal({"user": "u1"})
    assert make(key=KEY).open(token) == {"user": "u1"}


def test_a_short_key_is_refused():
    with pytest.raises(Invalid):
        Sessions(b"short")


def test_an_oversized_session_is_refused_at_seal_time():
    with pytest.raises(Invalid):
        make().seal({"blob": "x" * 5000})


def test_cookie_flags_are_set():
    cookie = make().set_cookie("abc")
    assert cookie.startswith(f"{sessions.COOKIE}=abc;")
    assert sessions.COOKIE.startswith("__Host-")
    for flag in ("Path=/", "Secure", "HttpOnly", "SameSite=Lax", "Max-Age=3600"):
        assert flag in cookie
    assert "Domain" not in cookie


def test_clearing_the_cookie_expires_it():
    cleared = make().clear_cookie()
    assert "Max-Age=0" in cleared and "Secure" in cleared


def test_csrf_token_is_tied_to_one_session():
    manager = make()
    token = manager.csrf_token("session-1")
    assert manager.csrf_ok("session-1", token)
    assert not manager.csrf_ok("session-2", token)
    assert not manager.csrf_ok("session-1", token + "x")
    assert not manager.csrf_ok("session-1", "é")
    assert not manager.csrf_ok(None, token)
    assert not manager.csrf_ok("session-1", None)


def test_read_cookie_finds_the_session_among_others():
    header = f"theme=dark; {sessions.COOKIE}=tok.en; other=1"
    assert sessions.read_cookie(header) == "tok.en"
    assert sessions.read_cookie("theme=dark") is None
    assert sessions.read_cookie(None) is None
    assert sessions.read_cookie("x" * 9000) is None


def test_session_ids_are_random():
    assert sessions.new_session_id() != sessions.new_session_id()


def test_sessions_take_their_key_and_flags_from_settings():
    from vector2.config.secret import Secret
    from vector2.web.settings import SessionSettings

    settings = SessionSettings(key=Secret("k" * 40), previous_key=Secret("o" * 40), max_age=600,
                               same_site="Strict")
    built = Sessions.from_settings(settings, clock=Clock())
    token = built.seal({"user": "u1"})
    assert built.open(token) == {"user": "u1"}
    assert "SameSite=Strict" in built.set_cookie(token)
    assert "SameSite=Strict" in built.clear_cookie()
    old = Sessions(b"o" * 40, max_age=600, clock=Clock()).seal({"user": "old"})
    assert built.open(old) == {"user": "old"}


def test_a_bad_same_site_is_refused():
    with pytest.raises(Invalid):
        Sessions(KEY, same_site="None")
