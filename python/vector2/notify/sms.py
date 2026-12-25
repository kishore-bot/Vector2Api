"""`Sms`, its Twilio sender and the fake for tests.
Request: https://www.twilio.com/docs/messaging/api/message-resource#create-a-message-resource"""

import base64
import json
import re
from collections.abc import Callable
from dataclasses import dataclass
from typing import Annotated, Any
from urllib.parse import urlencode

from vector2.config.secret import Secret
from vector2.config.settings import settings
from vector2.core.errors import Invalid, StartupError
from vector2.core.unit import Range
from vector2.notify.errors import NotifyError
from vector2.web.client import Client

MAX_SMS = 1600
_E164 = re.compile(r"\+[1-9][0-9]{6,14}")
_ACCOUNT = re.compile(r"AC[0-9a-fA-F]{32}")


@dataclass(frozen=True, slots=True)
class SmsMessage:
    to: str
    text: str


class Sms:
    """Inject it with `sms: Sms`."""

    # The job that sends, when the app has an outbox.
    _job: Callable[[], Any] = staticmethod(lambda: None)

    async def send(self, to: str, text: str) -> str:
        """Checks and sends, or queues, one message. `to` is in E.164 form, such as
        `+15005550006`. Returns the job ID, or the provider's ID when there is no outbox."""
        if not _E164.fullmatch(to):
            raise Invalid("a phone number is in E.164 form: + and 7 to 15 digits")
        if not 0 < len(text) <= MAX_SMS:
            raise Invalid(f"a text message has 1 to {MAX_SMS} characters")
        if job := self._job():
            return await job.enqueue((to, text), {}, 0)
        return await self.submit(to, text)

    async def submit(self, to: str, text: str) -> str:
        """Hands one checked message to the provider. `send` calls it."""
        raise NotImplementedError


class FakeSms(Sms):
    """Keeps the messages in `sent`."""

    def __init__(self) -> None:
        self.sent: list[SmsMessage] = []

    async def submit(self, to: str, text: str) -> str:
        self.sent.append(SmsMessage(to, text))
        return f"fake-{len(self.sent)}"


@settings("sms")
class SmsSettings:
    """`[sms]`: the Twilio account. `sender` is a number of the account."""

    account_sid: str
    auth_token: Secret
    sender: str
    timeout: Annotated[float, Range(1, 60)] = 10.0


class TwilioSms(Sms):
    def __init__(self, config: SmsSettings, client: Client | None = None):
        # The account is a part of the URL.
        if not _ACCOUNT.fullmatch(config.account_sid):
            raise StartupError("vector.toml [sms].account_sid is AC and 32 hex digits")
        if not _E164.fullmatch(config.sender):
            raise StartupError("vector.toml [sms].sender is a number in E.164 form")
        self._config = config
        self._client = client or Client(timeout=config.timeout)

    async def submit(self, to: str, text: str) -> str:
        config = self._config
        key = f"{config.account_sid}:{config.auth_token.reveal()}".encode()
        reply = await self._client.request(
            "POST", f"https://api.twilio.com/2010-04-01/Accounts/{config.account_sid}/Messages.json",
            headers={"authorization": f"Basic {base64.b64encode(key).decode()}",
                     "content-type": "application/x-www-form-urlencoded"},
            body=urlencode({"To": to, "From": config.sender, "Body": text}).encode())
        if not 200 <= reply.status < 300:
            raise NotifyError(f"Twilio did not take the message: HTTP {reply.status}")
        try:
            return str(json.loads(reply.body)["sid"])
        except (ValueError, KeyError, TypeError):
            return ""
