"""`[security]` headers on every answer, and `errors = "problem"` for the
RFC 9457 error shape. Without it the vector shape `{"error": {...}}` is used."""

import pytest

from vector2 import App, Invalid, StartupError, query, unit
from conftest import TCP


@unit
class Pages:
    @query(public=True)
    def home(self) -> str:
        return "home"

    @query(public=True)
    def fail(self) -> str:
        raise Invalid("bad input")


async def test_default_security_headers_are_sent(serving):
    app = App(Pages, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert reply.headers["x-content-type-options"] == "nosniff"
    assert reply.headers["referrer-policy"] == "no-referrer"
    assert reply.headers["x-frame-options"] == "DENY"
    assert "strict-transport-security" not in reply.headers, "dev sends no HSTS by default"


async def test_headers_are_sent_on_errors_too(serving):
    app = App(Pages, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/nothing-here")
    assert reply.status == 404
    assert reply.headers["x-content-type-options"] == "nosniff"


async def test_hsts_with_subdomains_when_asked(serving):
    app = App(Pages, config=TCP + "\n[security]\nhsts_seconds = 31536000\nhsts_subdomains = true\n")
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert reply.headers["strict-transport-security"] == "max-age=31536000; includeSubDomains"


async def test_frame_options_and_referrer_policy_can_change(serving):
    config = TCP + '\n[security]\nframe_options = "SAMEORIGIN"\nreferrer_policy = "same-origin"\n'
    app = App(Pages, config=config)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert reply.headers["x-frame-options"] == "SAMEORIGIN"
    assert reply.headers["referrer-policy"] == "same-origin"


async def test_content_security_policy_is_sent_as_given(serving):
    config = TCP + '\n[security]\ncontent_security_policy = "default-src \'none\'"\n'
    app = App(Pages, config=config)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert reply.headers["content-security-policy"] == "default-src 'none'"


async def test_security_headers_can_be_switched_off(serving):
    app = App(Pages, config=TCP + "\n[security]\nheaders = false\n")
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert "x-content-type-options" not in reply.headers
    assert "x-frame-options" not in reply.headers


def test_content_security_policy_must_be_ascii():
    config = TCP + '\n[security]\ncontent_security_policy = "default-src \'none\' \u00e9"\n'
    with pytest.raises(StartupError, match="ASCII"):
        App(Pages, config=config)


def test_unknown_frame_option_is_refused():
    with pytest.raises(StartupError, match="frame_options"):
        App(Pages, config=TCP + '\n[security]\nframe_options = "ALLOW-FROM"\n')


async def test_vector_error_shape_by_default(serving):
    app = App(Pages, config=TCP)
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/fail")
    assert reply.status == 422
    assert reply.json == {"error": {"code": "E_VALIDATION", "message": "bad input"}}


async def test_problem_shape_when_errors_is_problem(serving):
    app = App(Pages, config=TCP + 'errors = "problem"\n')
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/fail")
        missing = await client.call("GET", "/pages/nothing-here")
    assert reply.status == 422
    problem = reply.json
    assert "error" not in problem
    assert problem["type"] == "about:blank"
    assert problem["status"] == 422
    assert problem["code"] == "E_VALIDATION"
    assert problem["detail"] == "bad input"
    assert problem["title"] == "Unprocessable Entity"
    assert missing.status == 404
    assert missing.json["code"] == "E_NOT_FOUND"
    assert missing.json["status"] == 404


async def test_problem_shape_keeps_the_success_answers(serving):
    app = App(Pages, config=TCP + 'errors = "problem"\n')
    async with serving(app) as (client, _):
        reply = await client.call("GET", "/pages/home")
    assert reply.status == 200
    assert reply.json == "home"


def test_unknown_errors_setting_is_refused():
    with pytest.raises(StartupError, match="errors"):
        App(Pages, config=TCP + 'errors = "xml"\n')
