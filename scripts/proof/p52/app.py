"""The P52 proof app. `vector db` reads `app` from this module."""
import pathlib

from vector2 import App, command, unit
from vector2.events.mail import InboundMail
from vector2.mail import Mailer, Message
from vector2.mail.outbox import MailOutbox

WORK = pathlib.Path(__file__).resolve().parent


@unit(path="/")
class Outbox:
    mail: Mailer
    publishes = (InboundMail,)

    @command(public=True)
    async def send(self, to: str, subject: str) -> str:
        return await self.mail.send(Message(to=[to], subject=subject, text="Hello from the Vector2API P52 proof."))


app = App(Outbox, MailOutbox, config=WORK / "vector.toml")
