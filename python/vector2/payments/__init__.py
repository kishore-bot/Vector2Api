"""Optional add-on `payments`: charge AI agents per call with x402, and check AP2 mandates.

Install with `vector add payments` (the `cryptography` extra is needed only for AP2 mandates).
Nothing here runs unless an operation is marked with `@paid`. Spec versions and what is
unverified are in the module docstrings of `x402.py` and `ap2.py`.

    from vector2.payments import PaymentGate, paid
"""

from vector2.payments.ap2 import verify_mandate
from vector2.payments.gate import PaymentGate, PaymentReceipt, paid
from vector2.payments.x402 import Refused

__all__ = ["PaymentGate", "PaymentReceipt", "Refused", "paid", "verify_mandate"]
