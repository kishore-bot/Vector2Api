"""What the notify feature tells the core: the senders `Sms` and `Push`. Each one
sends through its outbox job, which the app must list in its units."""

import sys
from typing import TYPE_CHECKING

from vector2.config.settings import section_of
from vector2.core.graph.nodes import Node
from vector2.core.parts import Part, is_class, register

if TYPE_CHECKING:
    from vector2.core.graph import Graph


class NotifyPart(Part):
    def provide(self, wanted: type, graph: Graph, need: str) -> Node | None:
        if is_class(wanted, "vector2.notify.sms", "Sms"):
            return _sender(wanted, graph, "TwilioSms", "SmsOutbox.deliver", need)
        if is_class(wanted, "vector2.notify.push", "Push"):
            return _sender(wanted, graph, "FcmPush", "PushOutbox.deliver", need)
        return None


def _sender(wanted: type, graph: Graph, real: str, job_name: str, need: str) -> Node:
    module = sys.modules[wanted.__module__]
    section = getattr(module, f"{wanted.__name__}Settings")
    sender = getattr(module, real)(graph.read(section_of(section), section, need))
    sender._job = lambda: graph.jobs.get(job_name)
    return Node(wanted.__name__, "object", wanted, "app", sender)


register(NotifyPart())
