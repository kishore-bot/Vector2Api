"""Inbound mail: the gateway signature (generic HMAC and a pluggable verifier), replay window, and parsing.

Forged and stale signatures must be refused before the body is read. The success
path is tested through the verifier and the parser, because publishing needs a unit handler.
"""

import asyncio
import dataclasses
import hashlib
import hmac
import time

import pytest

from vector2.core.errors import Forbidden, Unavailable
from vector2.events.mail import InboundMail
from vector2.mail import MailSettings, MailTooLarge
from vector2.mail.inbound import SIGNATURE_HEADER, TIMESTAMP_HEADER, default_verifier, hmac_verifier, parse, receive
from vector2.config.secret import Secret
from vector2.core.osfs import selector_loop_factory

SECRET = b"gateway-secret-of-at-least-32-bytes!!"
BODY = (
    b"From: Ann <ann@example.com>\r\n"
    b"To: inbox@example.com\r\n"
    b"Subject: Order 42\r\n"
    b"Message-ID: <abc@example.com>\r\n"
    b"Content-Type: text/plain; charset=utf-8\r\n"
    b"\r\n"
    b"Please ship it.\r\n"
)


def sign(body: bytes, *, stamp: int, secret: bytes = SECRET) -> dict:
    digest = hmac.new(secret, str(stamp).encode() + b"." + body, hashlib.sha256).hexdigest()
    return {TIMESTAMP_HEADER: str(stamp), SIGNATURE_HEADER: f"sha256={digest}"}


def settings(**changes) -> MailSettings:
    base = MailSettings(host="smtp.example.com", port=465, tls="implicit", sender="noreply@example.com",
                        inbound_secret=Secret(SECRET.decode()), inbound_tolerance=300)
    return dataclasses.replace(base, **changes)


def test_valid_signature_is_accepted_inside_the_window():
    now = int(time.time())
    verify = hmac_verifier(SECRET, tolerance=300)
    assert verify(sign(BODY, stamp=now), BODY)


def test_forged_signature_is_refused():
    now = int(time.time())
    headers = sign(BODY, stamp=now, secret=b"x" * 40)  # signed with the wrong key
    assert not hmac_verifier(SECRET, tolerance=300)(headers, BODY)


def test_changed_body_breaks_the_signature():
    now = int(time.time())
    headers = sign(BODY, stamp=now)
    assert not hmac_verifier(SECRET, tolerance=300)(headers, BODY + b"Extra: line\r\n")


@pytest.mark.parametrize("stamp", [int(time.time()) - 3600, int(time.time()) + 3600])
def test_stale_or_future_timestamp_is_refused(stamp):
    assert not hmac_verifier(SECRET, tolerance=300)(sign(BODY, stamp=stamp), BODY)


@pytest.mark.parametrize("headers", [
    {},
    {TIMESTAMP_HEADER: "soon", SIGNATURE_HEADER: "sha256=00"},
    {TIMESTAMP_HEADER: str(int(time.time())), SIGNATURE_HEADER: "md5=00"},
    {TIMESTAMP_HEADER: str(int(time.time())), SIGNATURE_HEADER: "sha256=\u00e9\u00e9"},
])
def test_missing_or_malformed_headers_are_refused(headers):
    assert not hmac_verifier(SECRET, tolerance=300)(headers, BODY)


def test_header_names_are_case_insensitive():
    now = int(time.time())
    headers = {k.upper(): v for k, v in sign(BODY, stamp=now).items()}
    assert hmac_verifier(SECRET, tolerance=300)(headers, BODY)


def test_receive_refuses_a_forged_signature_before_publishing():
    headers = sign(BODY, stamp=int(time.time()), secret=b"y" * 40)
    with pytest.raises(Forbidden):
        asyncio.run(receive(BODY, headers, settings=settings()), loop_factory=selector_loop_factory())


def test_receive_refuses_missing_signature_when_inbound_is_off():
    with pytest.raises(Unavailable):
        asyncio.run(receive(BODY, {}, settings=settings(inbound_secret=None)), loop_factory=selector_loop_factory())


def test_receive_uses_a_custom_gateway_verifier():
    with pytest.raises(Forbidden):
        asyncio.run(receive(BODY, {}, settings=settings(), verify=lambda headers, body: False), loop_factory=selector_loop_factory())


def test_receive_refuses_bodies_over_the_limit_first():
    with pytest.raises(MailTooLarge):
        asyncio.run(receive(b"x" * 2000, {}, settings=settings(inbound_max_bytes=1024)), loop_factory=selector_loop_factory())


def test_default_verifier_uses_the_configured_secret_and_window():
    now = int(time.time())
    checker = default_verifier(settings(inbound_tolerance=60))
    assert checker(sign(BODY, stamp=now), BODY)
    assert not checker(sign(BODY, stamp=now - 120), BODY)


def test_parse_turns_a_raw_message_into_the_event():
    found = parse(BODY, received=1234.5)
    assert isinstance(found, InboundMail)
    assert found.sender == "ann@example.com"
    assert found.recipients == ["inbox@example.com"]
    assert found.subject == "Order 42"
    assert found.text.strip() == "Please ship it."
    assert found.message_id == "<abc@example.com>"
    assert found.received == 1234.5


def test_parse_cuts_long_text_to_the_event_limit():
    long_body = BODY.replace(b"Please ship it.", b"a" * 100_000)
    assert len(parse(long_body, received=0).text) == 32 * 1024


def test_parse_handles_a_message_without_text():
    raw = b"From: a@example.com\r\nTo: b@example.com\r\nSubject: none\r\n\r\n"
    assert parse(raw, received=0).text == ""

