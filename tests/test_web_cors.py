"""CORS: exact origins, no wildcard with credentials, preflight checks."""

import pytest

from vector2.core.errors import Forbidden, StartupError
from vector2.web import cors


def make(**changes):
    args = dict(origins=["https://app.example.com"], methods=["GET", "POST"], headers=["content-type"],
                expose=[], credentials=False, max_age=600)
    args.update(changes)
    return cors.policy(**args)


def test_an_origin_is_matched_exactly_and_case_insensitively():
    policy = make()
    assert cors.allowed(policy, "https://app.example.com")
    assert cors.allowed(policy, "HTTPS://App.Example.com")
    assert cors.valid_origin("HTTPS://App.Example.com/") == "https://app.example.com"


@pytest.mark.parametrize("origin", [
    "null",
    "",
    None,
    "https://app.example.com.attacker.net",
    "https://evil.app.example.com",
    "https://app.example.co",
    "http://app.example.com",
    "https://app.example.com:8443",
])
def test_look_alike_and_wrong_origins_are_refused(origin):
    assert not cors.allowed(make(), origin)
    assert cors.simple_headers(make(), origin) == {}


@pytest.mark.parametrize("bad", [
    "app.example.com",
    "ftp://app.example.com",
    "https://app.example.com/path",
    "https://app.example.com?x=1",
    "https://user@app.example.com",
    "https://app.example.com:0",
    "https://*.example.com",
    "https://app example.com",
    "https://app.example.com#frag",
])
def test_a_configured_origin_must_be_exact(bad):
    with pytest.raises(StartupError):
        make(origins=[bad])


def test_no_origins_means_cors_is_off():
    policy = make(origins=[])
    assert not cors.allowed(policy, "https://app.example.com")
    assert cors.simple_headers(policy, "https://app.example.com") == {}


def test_wildcard_alone_is_allowed_without_credentials():
    policy = make(origins=["*"])
    assert cors.simple_headers(policy, "https://anything.example") == {"Access-Control-Allow-Origin": "*"}


def test_wildcard_with_credentials_is_refused():
    with pytest.raises(StartupError):
        make(origins=["*"], credentials=True)


def test_wildcard_mixed_with_origins_is_refused():
    with pytest.raises(StartupError):
        make(origins=["*", "https://app.example.com"])


def test_reflected_origin_sends_vary_and_credentials_flag():
    headers = cors.simple_headers(make(credentials=True, expose=["x-total"]), "https://app.example.com")
    assert headers["Access-Control-Allow-Origin"] == "https://app.example.com"
    assert headers["Vary"] == "Origin"
    assert headers["Access-Control-Allow-Credentials"] == "true"
    assert headers["Access-Control-Expose-Headers"] == "x-total"


def test_preflight_answers_for_an_allowed_request():
    headers = cors.preflight_headers(make(), "https://app.example.com", "POST", "Content-Type")
    assert headers["Access-Control-Allow-Methods"] == "GET, POST"
    assert headers["Access-Control-Allow-Headers"] == "content-type"
    assert headers["Access-Control-Max-Age"] == "600"
    assert "Access-Control-Request-Method" in headers["Vary"]


def test_preflight_refuses_an_origin_that_is_not_allowed():
    with pytest.raises(Forbidden):
        cors.preflight_headers(make(), "https://evil.example.com", "GET", None)


def test_preflight_refuses_a_method_that_is_not_allowed():
    with pytest.raises(Forbidden):
        cors.preflight_headers(make(), "https://app.example.com", "DELETE", None)


def test_preflight_refuses_a_header_that_is_not_allowed():
    with pytest.raises(Forbidden):
        cors.preflight_headers(make(), "https://app.example.com", "POST", "content-type, x-admin")


def test_preflight_refuses_too_many_requested_headers():
    many = ",".join(f"x-h{i}" for i in range(40))
    with pytest.raises(Forbidden):
        cors.preflight_headers(make(headers=[f"x-h{i}" for i in range(40)]), "https://app.example.com", "GET", many)


def test_a_bad_method_or_header_name_in_config_is_refused():
    with pytest.raises(StartupError):
        make(methods=["GET POST"])
    with pytest.raises(StartupError):
        make(headers=["x:bad"])
