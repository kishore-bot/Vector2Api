"""The events that were handled. A row has a hash only, never a part of the event."""

from datetime import datetime
from typing import Annotated

from vector2.core.unit import MaxLen
from vector2.data.model import Model, key, now


class WebhookReceipt(Model, table="webhook_receipts"):
    """No tenant: the call of a sender has no caller. The key is what makes a
    second delivery of the same event fail, also when both arrive at once."""

    id: Annotated[str, MaxLen(64)] = key()
    at: datetime = now()


MODELS = (WebhookReceipt,)
