"""SMS and push. No call goes to a real service."""

import base64
import json
from urllib.parse import parse_qs

import pytest

from vector2 import App, Secret, StartupError, command, unit
from vector2.core.errors import Invalid
from vector2.notify import (FakePush, FakeSms, NotifyError, Push, PushMessage, PushOutbox, PushSettings, Sms,
                            SmsMessage, SmsOutbox, SmsSettings)
from vector2.notify.push import FcmPush
from vector2.notify.sms import TwilioSms
from vector2.testing import TestApp
from vector2.web.client import Client, Response

SID = "AC" + "0" * 32
TO = "+15005550006"


class Wire:
    """Stands for the network: keeps the calls and answers in turn."""

    def __init__(self, *answers: tuple[int, dict]):
        self.calls, self.answers = [], list(answers)

    def client(self) -> Client:
        return Client(transport=self, resolve=lambda *a, **k: [(2, 1, 6, "", ("93.184.216.34", 443))])

    def __call__(self, target, method, headers, body, timeout, most):
        self.calls.append((target.host, target.path, method, dict(headers), body))
        status, answer = self.answers.pop(0)
        return Response(status, {}, json.dumps(answer).encode())


def twilio(wire: Wire) -> TwilioSms:
    return TwilioSms(SmsSettings(SID, Secret("the-token"), "+15005550001"), wire.client())


async def test_the_twilio_request():
    wire = Wire((201, {"sid": "SM1"}))
    assert await twilio(wire).send(TO, "hello & bye") == "SM1"
    [(host, path, method, headers, body)] = wire.calls
    assert (host, path, method) == ("api.twilio.com", f"/2010-04-01/Accounts/{SID}/Messages.json", "POST")
    assert base64.b64decode(headers["authorization"].removeprefix("Basic ")) == f"{SID}:the-token".encode()
    assert parse_qs(body.decode()) == {"To": [TO], "From": ["+15005550001"], "Body": ["hello & bye"]}


async def test_a_refusal_says_no_number_and_no_token():
    wire = Wire((400, {"message": f"{TO} is bad"}))
    with pytest.raises(NotifyError) as refused:
        await twilio(wire).send(TO, "hi")
    assert "400" in str(refused.value) and TO not in str(refused.value) and "token" not in str(refused.value)


@pytest.mark.parametrize(("to", "text"), [("015005550006", "a"), ("+1500", "a"), (TO + "\n", "a"),
                                          ("+1500555000611111", "a"), (TO, ""), (TO, "a" * 1601)])
async def test_bad_messages_are_not_sent(to, text):
    fake = FakeSms()
    with pytest.raises(Invalid):
        await fake.send(to, text)
    assert fake.sent == []


async def test_the_job_is_used_when_there_is_one():
    queued = []

    class Job:
        async def enqueue(self, args, kwargs, after):
            queued.append(args)
            return "job-1"

    wire = Wire()
    sender = twilio(wire)
    sender._job = Job
    assert await sender.send(TO, "later") == "job-1"
    assert queued == [(TO, "later")] and wire.calls == []


async def test_the_fcm_requests_and_the_signature():
    pytest.importorskip("cryptography")
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding, rsa

    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                            serialization.NoEncryption()).decode()
    ok = (200, {"name": "projects/acme-app/messages/1"})
    wire = Wire((200, {"access_token": "at", "expires_in": 3600}), ok, ok,
                (200, {"access_token": "at2", "expires_in": 3600}), (404, {}))
    now = [1_000_000.0]
    push = FcmPush(PushSettings("acme-app", "a@acme.iam.gserviceaccount.com", Secret(pem)), wire.client(),
                   lambda: now[0])
    assert await push.send(PushMessage("dev:abc-1", "Hi", "There")) == "projects/acme-app/messages/1"
    await push.send(PushMessage("dev", "Again", ""))
    host, path, _, _, body = wire.calls[0]
    assert (host, path) == ("oauth2.googleapis.com", "/token")
    head, claims, signature = parse_qs(body.decode())["assertion"][0].split(".")
    key.public_key().verify(base64.urlsafe_b64decode(signature + "=="), f"{head}.{claims}".encode(),
                            padding.PKCS1v15(), hashes.SHA256())
    claims = json.loads(base64.urlsafe_b64decode(claims + "=="))
    assert claims["aud"] == "https://oauth2.googleapis.com/token" and claims["exp"] - claims["iat"] == 3600
    host, path, _, headers, body = wire.calls[1]
    assert (host, path) == ("fcm.googleapis.com", "/v1/projects/acme-app/messages:send")
    assert headers["authorization"] == "Bearer at" and json.loads(body)["message"]["token"] == "dev:abc-1"
    now[0] += 3600
    with pytest.raises(NotifyError, match="404"):
        await push.send(PushMessage("dev", "Late", ""))
    assert len(wire.calls) == 5


def test_a_bad_key_or_account_stops_the_app():
    with pytest.raises(StartupError, match="account_sid"):
        TwilioSms(SmsSettings("AC/../x", Secret("t"), "+15005550001"))
    pytest.importorskip("cryptography")
    with pytest.raises(StartupError, match="PEM"):
        FcmPush(PushSettings("acme-app", "a@b", Secret("not a key")))


@unit
class Shop:
    sms: Sms
    push: Push

    @command(path="/tell", public=True)
    async def tell(self) -> None:
        await self.sms.send(TO, "ready")
        await self.push.send(PushMessage("dev", "ready", "now"))


async def test_fakes_replace_the_senders_in_an_app():
    sms, push = FakeSms(), FakePush()
    async with TestApp(App(Shop, config={}, provide=[sms, push])) as client:
        assert (await client.call("Shop.tell")).status in (200, 204)
    assert sms.sent == [SmsMessage(TO, "ready")] and push.sent == [PushMessage("dev", "ready", "now")]


def test_the_outboxes_are_jobs_of_the_app():
    config = {"sms": {"account_sid": SID, "auth_token": "x", "sender": "+15005550001"},
              "database": {"name": "x.db", "kind": "sqlite"}}
    assert SmsOutbox and PushOutbox
    with pytest.raises(StartupError):
        App(Shop, config={"sms": config["sms"]})  # no [push]
