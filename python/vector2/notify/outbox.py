"""The jobs that send queued messages. Add the one you need to the app's units.
A failed send is tried again, so a message can arrive twice after a timeout."""

from vector2.core.unit import unit
from vector2.jobs.api import job
from vector2.notify.push import Push, PushMessage
from vector2.notify.sms import Sms


@unit
class SmsOutbox:
    sms: Sms

    @job(retries=5, deadline="60s", concurrency=4)
    async def deliver(self, to: str, text: str) -> None:
        await self.sms.submit(to, text)


@unit
class PushOutbox:
    push: Push

    @job(retries=5, deadline="60s", concurrency=4)
    async def deliver(self, to: str, title: str, body: str) -> None:
        await self.push.submit(PushMessage(to, title, body))
