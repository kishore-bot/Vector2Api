"""`MailOutbox`: the durable job that submits queued mail.

Add it to the app's units. `Mailer.send` stores each message as a job here,
so a relay outage delays mail and does not lose it.
"""

from vector2.core.unit import unit
from vector2.jobs.api import job
from vector2.mail.message import decode_payload
from vector2.mail.settings import MailSettings
from vector2.mail.smtp import submit
from vector2.runtime.pools import Pool

# Submissions block on the network. Their own pool keeps them off the request threads.
_pool = Pool("mail", size=4, queue=64)


@unit
class MailOutbox:
    settings: MailSettings

    @job(retries=8, deadline="120s", concurrency=4)
    async def deliver(self, payload: str) -> None:
        """Submit one stored message. Temporary failures retry with backoff, permanent ones stop."""
        envelope = decode_payload(payload)
        await _pool.run(submit, self.settings, envelope)
