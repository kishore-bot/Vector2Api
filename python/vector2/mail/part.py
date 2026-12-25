"""What the mail feature tells the core: the `Mailer` of `[mail]`. Sending stores a
job for `MailOutbox`, which the app must list in its units."""

from typing import TYPE_CHECKING

from vector2.core.errors import Unavailable
from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class MailPart(Part):
    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if not is_class(wanted, "vector2.mail.send", "Mailer"):
            return None
        from vector2.mail.settings import MailSettings
        from vector2.mail.settings import check as check_mail
        from vector2.mail.send import JOB_NAME as MAIL_JOB
        from vector2.mail.send import Mailer

        settings = graph.read("mail", MailSettings, need)
        check_mail(settings, graph.config.flavor)

        async def enqueue(payload: str, *, after: str | float = 0) -> str:
            job = graph.jobs.get(MAIL_JOB)
            if job is None:
                raise Unavailable("mail is not sent: add MailOutbox to the app's units")
            return await job.enqueue((payload,), {}, after)

        return Node("Mailer", "object", Mailer, "app", Mailer(settings, enqueue))


register(MailPart())
