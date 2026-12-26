"""Signed calls from other services, each one handled once.

    @unit
    class Billing:
        db: Db

        @webhook(path="/stripe", sender=Stripe)
        async def paid(self, event: StripeEvent) -> None: ...
"""

from vector2.webhooks import part as _part  # noqa: F401, registers the webhooks part with the core
from vector2.webhooks.mark import webhook
from vector2.webhooks.senders import Delivery, GitHub, Hmac, Sender, Stripe
from vector2.webhooks.stored import MODELS, WebhookReceipt

__all__ = ["MODELS", "Delivery", "GitHub", "Hmac", "Sender", "Stripe", "WebhookReceipt", "webhook"]
