"""Outgoing mail: checks, header safety, settings rules, relay replies, and retry classes.

A loopback fake SMTP server (stdlib only) answers the submission. Nothing leaves the machine.
"""

import asyncio
import base64
import dataclasses
import smtplib
import socket
import ssl
import threading

import pytest

from vector2.config.secret import Secret
from vector2.core.errors import StartupError
from vector2.jobs.api import JobArguments
from vector2.mail import Attachment, MailInvalid, MailRejected, MailTemporary, Mailer, Message, render
from vector2.mail.message import build, decode_payload, encode_payload
from vector2.mail.settings import MailSettings, check
from vector2.mail.smtp import classify, submit, tls_context
from vector2.mail.send import JOB_NAME
from vector2.core.osfs import selector_loop_factory


class FakeSmtp:
    """A one-connection-at-a-time SMTP server on 127.0.0.1. It records what it receives."""

    def __init__(self, *, rcpt=250, data=250, starttls=False, auth=True):
        self.rcpt, self.data, self.starttls, self.auth = rcpt, data, starttls, auth
        self.sender = None
        self.recipients = []
        self.body = b""
        self.credentials = None
        self.sock = socket.create_server(("127.0.0.1", 0))
        self.port = self.sock.getsockname()[1]
        self.thread = threading.Thread(target=self._serve, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.sock.close()
        self.thread.join(timeout=5)

    def _serve(self):
        try:
            conn, _ = self.sock.accept()
        except OSError:
            return
        with conn, conn.makefile("rwb") as f:
            def send(line: str) -> None:
                f.write(line.encode() + b"\r\n")
                f.flush()

            send("220 fake relay ready")
            while True:
                raw = f.readline()
                if not raw:
                    return
                line = raw.rstrip(b"\r\n").decode("utf-8", "replace")
                verb = line.upper()
                if verb.startswith(("EHLO", "HELO")):
                    features = ["fake", *(["STARTTLS"] if self.starttls else []),
                                *(["AUTH PLAIN"] if self.auth else []), "SIZE 100000"]
                    for i, text in enumerate(features):
                        send(("250-" if i < len(features) - 1 else "250 ") + text)
                elif verb.startswith("AUTH PLAIN"):
                    blob = base64.b64decode(line.split(" ", 2)[2]).split(b"\0")
                    self.credentials = (blob[1].decode(), blob[2].decode())
                    send("235 authenticated")
                elif verb.startswith("MAIL FROM"):
                    self.sender = line[len("MAIL FROM:"):].split()[0].strip("<>")  # drop SIZE= and other parameters
                    send("250 sender ok")
                elif verb.startswith("RCPT TO"):
                    self.recipients.append(line[len("RCPT TO:"):].strip("<> "))
                    send(f"{self.rcpt} recipient reply" if self.rcpt != 250 else "250 recipient ok")
                elif verb == "DATA":
                    send("354 go ahead")
                    lines_in = []
                    while True:
                        row = f.readline()
                        if row in (b".\r\n", b""):
                            break
                        lines_in.append(row)
                    self.body = b"".join(lines_in)
                    send(f"{self.data} data reply" if self.data != 250 else "250 queued")
                elif verb == "QUIT":
                    send("221 bye")
                    return
                else:
                    send("502 not implemented")


def settings(**changes) -> MailSettings:
    base = MailSettings(host="127.0.0.1", port=587, tls="none", sender="noreply@example.com", timeout=5)
    return dataclasses.replace(base, **changes)


def message(**changes) -> Message:
    base = dict(to=["ann@example.com"], subject="Hello", text="Hi Ann")
    base.update(changes)
    return Message(**base)


def test_submit_delivers_envelope_and_bcc_recipients():
    with FakeSmtp() as fake:
        found = build(message(bcc=["audit@example.com"]), settings(port=fake.port))
        refused = submit(settings(port=fake.port), found)
    assert refused == 0
    assert fake.sender == "noreply@example.com"
    assert fake.recipients == ["ann@example.com", "audit@example.com"]
    assert b"Subject: Hello" in fake.body
    assert b"Bcc:" not in fake.body


def test_submit_sends_password_over_auth_when_configured():
    with FakeSmtp() as fake:
        found = settings(port=fake.port, username="sender", password=Secret("pw-for-tests"))
        submit(found, build(message(), found))
    assert fake.credentials == ("sender", "pw-for-tests")


def test_recipient_4xx_is_temporary_and_5xx_is_rejected():
    with FakeSmtp(rcpt=451) as fake:
        with pytest.raises(MailTemporary):
            submit(settings(port=fake.port), build(message(), settings(port=fake.port)))
    with FakeSmtp(rcpt=550) as fake:
        with pytest.raises(MailRejected) as caught:
            submit(settings(port=fake.port), build(message(), settings(port=fake.port)))
    assert isinstance(caught.value, JobArguments)  # the job runner never retries it


def test_data_5xx_is_rejected_and_data_4xx_is_temporary():
    with FakeSmtp(data=554) as fake:
        with pytest.raises(MailRejected):
            submit(settings(port=fake.port), build(message(), settings(port=fake.port)))
    with FakeSmtp(data=421) as fake:
        with pytest.raises(MailTemporary):
            submit(settings(port=fake.port), build(message(), settings(port=fake.port)))


def test_connection_refused_is_temporary():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    with pytest.raises(MailTemporary):
        submit(settings(port=port), build(message(), settings(port=port)))


def test_starttls_refused_when_relay_does_not_offer_it():
    with FakeSmtp(starttls=False) as fake:
        found = settings(port=fake.port, tls="starttls")
        with pytest.raises(MailRejected, match="STARTTLS"):
            submit(found, build(message(), found))


def test_certificates_are_checked_unless_turned_off():
    checked = tls_context(settings(tls="starttls", verify_certificates=True))
    assert checked.verify_mode == ssl.CERT_REQUIRED and checked.check_hostname
    assert checked.minimum_version >= ssl.TLSVersion.TLSv1_2
    loose = tls_context(settings(tls="starttls", verify_certificates=False))
    assert loose.verify_mode == ssl.CERT_NONE and not loose.check_hostname


def test_certificate_failure_is_rejected_not_retried():
    error = ssl.SSLCertVerificationError("certificate verify failed")
    assert isinstance(classify(error), MailRejected)
    assert isinstance(classify(smtplib.SMTPServerDisconnected("gone")), MailTemporary)
    assert classify(ValueError("bug")) is None


@pytest.mark.parametrize("changes, message_text", [
    ({"tls": "none", "username": "u", "password": Secret("p" * 12)}, "only over TLS"),
    ({"port": 465, "tls": "starttls"}, "implicit TLS"),
])
def test_dev_settings_refuse_unsafe_combinations(changes, message_text):
    with pytest.raises(StartupError, match=message_text):
        check(settings(**changes), "dev")


def test_release_refuses_plain_unauthenticated_and_unchecked_relays():
    with pytest.raises(StartupError, match="refuses tls"):
        check(settings(tls="none"), "release")
    with pytest.raises(StartupError, match="unauthenticated"):
        check(settings(tls="starttls"), "release")
    released = settings(tls="starttls", username="u", password=Secret("p" * 12))
    check(released, "release")
    with pytest.raises(StartupError, match="verify_certificates"):
        check(dataclasses.replace(released, verify_certificates=False), "release")


def test_header_injection_is_refused():
    with pytest.raises(MailInvalid):
        build(message(subject="Hi\r\nBcc: victim@example.com"), settings())
    with pytest.raises(MailInvalid):
        build(message(to=["ann@example.com\r\nRCPT TO:<x@example.com>"]), settings())
    with pytest.raises(MailInvalid):
        build(message(to=["Ann <ann@example.com>"]), settings())
    with pytest.raises(MailInvalid):
        build(message(reply_to="a@example.com\nX-Evil: 1"), settings())


def test_attachment_limits_and_safe_file_names():
    small = settings(max_attachment_bytes=100)
    with pytest.raises(MailInvalid, match="attachments"):
        build(message(attachments=[Attachment("a.bin", b"x" * 101)]), small)
    with pytest.raises(MailInvalid, match="message"):
        build(message(text="x" * 50_000), settings())
    found = build(message(attachments=[Attachment("../../evil\r\n.txt", b"ok", "text/plain")]), settings())
    assert b'filename="evil.txt"' in found.data


def test_render_fills_values_and_escapes_html():
    assert render("Hello $name", {"name": "Ann"}) == "Hello Ann"
    assert render("<b>$name</b>", {"name": "<i>&"}, html_safe=True) == "<b>&lt;i&gt;&amp;</b>"
    with pytest.raises(MailInvalid):
        render("Hello $name", {})


def test_payload_round_trips_the_exact_bytes():
    envelope = build(message(bcc=["audit@example.com"]), settings())
    assert decode_payload(encode_payload(envelope)) == envelope
    with pytest.raises(MailRejected):
        decode_payload("{not json")


def test_mailer_queues_the_payload_under_the_outbox_job():
    queued = []

    async def enqueue(payload, *, after=0):
        queued.append((payload, after))
        return "job-1"

    job_id = asyncio.run(Mailer(settings(), enqueue).send(message(), after="5m"), loop_factory=selector_loop_factory())
    assert job_id == "job-1"
    payload, after = queued[0]
    assert after == "5m"
    assert decode_payload(payload).recipients == ("ann@example.com",)
    assert JOB_NAME == "MailOutbox.deliver"
