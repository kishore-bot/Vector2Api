"""The payments that were claimed. `vector db migrate` makes the table, as for the other add-ons."""

from typing import Annotated

from vector2.core.unit import MaxLen
from vector2.data.model import Model, key


class PaymentReceipt(Model, table="payment_receipts", unique=[("tenant", "mandate")]):
    """One payment that was verified and claimed. Its `id` is a digest, never the payload."""

    id: Annotated[str, MaxLen(64)] = key()
    network: Annotated[str, MaxLen(128)]
    asset: Annotated[str, MaxLen(128)]
    operation: Annotated[str, MaxLen(256)]
    payer: Annotated[str, MaxLen(256)]
    amount: Annotated[str, MaxLen(80)]
    status: Annotated[str, MaxLen(32)]
    created_at: Annotated[str, MaxLen(40)]
    expires_at: Annotated[str, MaxLen(40)]
    # The gate's tenant and the digest of the AP2 mandate: one mandate pays once in a tenant.
    # Both are empty for a payment without a mandate.
    tenant: Annotated[str, MaxLen(256)] | None = None
    mandate: Annotated[str, MaxLen(64)] | None = None


MODELS = (PaymentReceipt,)
