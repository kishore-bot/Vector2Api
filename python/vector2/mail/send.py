"""`Mailer`: the API a unit uses to send mail.

    @unit
    class Orders:
        mail: Mailer

        @command(allow="orders:write")
        async def placed(self, to: str) -> None:
            await self.mail.send(Message(to=[to], subject="Order placed", text="Thank you."))

`send` checks the message and stores it as a job. It returns the job ID, not
the delivery result: the outbox sends later and retries temporary failures.
"""

from collections.abc import Awaitable, Callable

from vector2.mail.message import Message, build, encode_payload
from vector2.mail.settings import MailSettings

# The job that submits stored mail, as the app names it: `MailOutbox.deliver`.
JOB_NAME = "MailOutbox.deliver"


class Mailer:
    """Checks a message, then stores it for the `MailOutbox` job. Inject it with `mail: Mailer`."""

    def __init__(self, settings: MailSettings, enqueue: Callable[..., Awaitable[str]]):
        self._settings = settings
        self._enqueue = enqueue

    async def send(self, message: Message, *, after: str | float = 0) -> str:
        """Queue the message and return its job ID. `after` delays it, such as "5m".

        Raises `MailInvalid` for a bad address, a header with a line break, or a size limit.
        Nothing is queued in that case."""
        envelope = build(message, self._settings)
        return await self._enqueue(encode_payload(envelope), after=after)
