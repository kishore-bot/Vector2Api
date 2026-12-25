"""`Push`, its Firebase Cloud Messaging sender and the fake for tests.
Requests: https://firebase.google.com/docs/cloud-messaging/send/v1-api and
https://developers.google.com/identity/protocols/oauth2/service-account"""

import base64
import json
import re
import time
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

TOKEN_URL = "https://oauth2.googleapis.com/token"
SCOPE = "https://www.googleapis.com/auth/firebase.messaging"
# FCM takes at most 4096 bytes for one message.
MAX_PUSH_BYTES = 4000
_DEVICE = re.compile(r"[A-Za-z0-9_:%.\-]{1,4096}")
_PROJECT = re.compile(r"[a-z][a-z0-9\-]{4,61}[a-z0-9]")


@dataclass(frozen=True, slots=True)
class PushMessage:
    # The registration token of one device.
    to: str
    title: str
    body: str


class Push:
    """Inject it with `push: Push`."""

    # The job that sends, when the app has an outbox.
    _job: Callable[[], Any] = staticmethod(lambda: None)

    async def send(self, message: PushMessage) -> str:
        """Checks and sends, or queues, one message. Returns the job ID, or the
        provider's ID when there is no outbox."""
        if not _DEVICE.fullmatch(message.to):
            raise Invalid("the device token is not valid")
        size = len(message.title.encode()) + len(message.body.encode())
        if not message.title or size > MAX_PUSH_BYTES:
            raise Invalid(f"a push message has a title, and at most {MAX_PUSH_BYTES} bytes with its body")
        if job := self._job():
            return await job.enqueue((message.to, message.title, message.body), {}, 0)
        return await self.submit(message)

    async def submit(self, message: PushMessage) -> str:
        """Hands one checked message to the provider. `send` calls it."""
        raise NotImplementedError


class FakePush(Push):
    """Keeps the messages in `sent`."""

    def __init__(self) -> None:
        self.sent: list[PushMessage] = []

    async def submit(self, message: PushMessage) -> str:
        self.sent.append(message)
        return f"fake-{len(self.sent)}"


@settings("push")
class PushSettings:
    """`[push]`: from the JSON key of a Firebase service account. `private_key`
    is its PEM text, kept in the vault."""

    project_id: str
    client_email: str
    private_key: Secret
    timeout: Annotated[float, Range(1, 60)] = 10.0


def _url64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def _signer(pem: str) -> Callable[[bytes], bytes]:
    """RS256 with the key of the service account."""
    try:
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import padding, rsa
    except ImportError:
        raise StartupError('[push] signs with RS256. Install it: pip install "cryptography"') from None
    try:
        key = serialization.load_pem_private_key(pem.encode(), password=None)
    except (ValueError, TypeError):
        key = None
    if not isinstance(key, rsa.RSAPrivateKey):
        raise StartupError("[push].private_key is not an RSA key in PEM form")
    return lambda data: key.sign(data, padding.PKCS1v15(), hashes.SHA256())


class FcmPush(Push):
    def __init__(self, config: PushSettings, client: Client | None = None, clock: Callable[[], float] = time.time):
        # The project is a part of the URL.
        if not _PROJECT.fullmatch(config.project_id):
            raise StartupError("vector.toml [push].project_id is not a Firebase project ID")
        self._config = config
        self._client = client or Client(timeout=config.timeout)
        self._clock = clock
        self._sign = _signer(config.private_key.reveal())
        self._token, self._until = "", 0.0

    async def submit(self, message: PushMessage) -> str:
        body = {"message": {"token": message.to,
                            "notification": {"title": message.title, "body": message.body}}}
        reply = await self._client.request(
            "POST", f"https://fcm.googleapis.com/v1/projects/{self._config.project_id}/messages:send",
            headers={"authorization": f"Bearer {await self._access_token()}", "content-type": "application/json"},
            body=json.dumps(body).encode())
        if reply.status == 401:
            self._until = 0.0
        if reply.status != 200:
            raise NotifyError(f"Firebase did not take the message: HTTP {reply.status}")
        try:
            return str(json.loads(reply.body)["name"])
        except (ValueError, KeyError, TypeError):
            return ""

    async def _access_token(self) -> str:
        now = self._clock()
        if now < self._until:
            return self._token
        claims = {"iss": self._config.client_email, "scope": SCOPE, "aud": TOKEN_URL,
                  "iat": int(now), "exp": int(now) + 3600}
        signed = ".".join(_url64(json.dumps(part, separators=(",", ":")).encode())
                          for part in ({"alg": "RS256", "typ": "JWT"}, claims))
        form = {"grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
                "assertion": f"{signed}.{_url64(self._sign(signed.encode()))}"}
        reply = await self._client.request("POST", TOKEN_URL, body=urlencode(form).encode(),
                                           headers={"content-type": "application/x-www-form-urlencoded"})
        try:
            found = json.loads(reply.body)
            token, lifetime = str(found["access_token"]), int(found["expires_in"])
        except (ValueError, KeyError, TypeError):
            raise NotifyError(f"Google gave no access token: HTTP {reply.status}") from None
        # A minute early, so that it cannot end on the way.
        self._token, self._until = token, now + lifetime - 60
        return token
