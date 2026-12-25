"""The paid-operation gate: `@paid(gate, "0.01")` above an operation makes it cost money.

    payments = PaymentGate(facilitator="https://facilitator.example", network="base-sepolia",
                           asset="0x0000000000000000000000000000000000000001", pay_to="0x0000000000000000000000000000000000000002")
    payments.bind(db)                  # the Db, once at startup; the replay store and audit use it

    @dataclass
    class Answer:
        text: str

    @unit(path="/answers")
    class Answers:
        @command(public=True)
        @paid(payments, "0.01")
        async def create(self, question: str) -> Answer: ...

Flow for one HTTP call (x402 v2, see x402.py):
1. No `PAYMENT-SIGNATURE` header: 402 with the requirements in `PAYMENT-REQUIRED`. Not run.
2. Bad header, or terms other than ours: 402. Not run.
3. AP2 mandate, when `ap2_key` is set: missing or invalid: 402. Not run.
4. Facilitator `/verify` says invalid: 402. Facilitator timeout or error: 503. Not run.
5. The payment is claimed in PostgreSQL. A payment or a mandate seen before is refused (402).
   Not run. A unique constraint decides it, also between two calls at the same time.
6. The operation runs. A failed operation (status >= 400, or an error) is not settled.
7. Facilitator `/settle`. Success: the result goes out with `PAYMENT-RESPONSE`.
   Before settle the claim is marked `settling`; if that fails, 503 goes out and nothing is charged.
   An answer of `success: false`: the result is WITHHELD, 402 goes out, and the claim stays
   `settle_failed`. No money moved.
   A timeout, an error or an answer without a true or false `success`: the money may have moved. The result is
   WITHHELD, 503 goes out without new terms (so the client does not pay twice), and the claim
   stays `settle_unknown`. The owner checks the payment on the network. Not decided here.
   The command is never run again after settle, and the claim, its status and the audit
   rows are written in their own transactions, so a failed command does not erase them.
   A write that fails after settle is tried again. When it still fails, the claim stays
   `settling`, a log line says what to write, and the answer does not change.

Every decision is an audit row (action `payment.served`, `payment.refused`, `payment.unsettled`).
The payment payload and the mandate are never written to the audit row, only the payer address,
amount, network and a reason code. Outside HTTP (no request), a paid operation is refused.
"""

import asyncio
import functools
import hashlib
import inspect
import logging
import time
from datetime import UTC, datetime, timedelta
from decimal import Decimal, InvalidOperation

from vector2.core.errors import Conflict, DatabaseError, StartupError, Unavailable, VectorError
from vector2.core.reply import Reply, as_reply, current_request
from vector2.data import audit
from vector2.data.tx import apart, outside
from vector2.payments import ap2, x402
from vector2.payments.stored import PaymentReceipt

MAX_AMOUNT = 10**15
# Seconds before each further try of a write after settle.
RECORD_WAITS = (0.1, 0.5, 1.0)
# Seconds for all writes after settle, well below the request deadline of 30.
RECORD_SECONDS = 5.0
log = logging.getLogger(__name__)

class PaymentRequired(VectorError):
    """A paid operation was called outside HTTP, where the 402 answer cannot be sent."""

    status = 402
    code = "E_PAYMENT_REQUIRED"

class PaymentGate:
    """One payee: a network, an asset, a receiving address and a facilitator. Provider-neutral
    names: the facilitator is any x402 facilitator URL that the owner configures."""

    def __init__(self, *, facilitator: str, network: str, asset: str, pay_to: str, decimals: int = 6,
                 base_url: str = "", timeout: float = 5.0, max_seconds: int = 60, tenant: str = "default",
                 ap2_key: bytes | None = None):
        if not (type(decimals) is int and 0 <= decimals <= 18):
            raise ValueError("Give decimals as an integer from 0 to 18")
        if not (type(max_seconds) is int and 1 <= max_seconds <= 3600):
            raise ValueError("Give max_seconds as an integer from 1 to 3600")
        self.network, self.asset, self.pay_to = network, asset, pay_to
        self.decimals, self.base_url, self.max_seconds, self.tenant = decimals, base_url.rstrip("/"), max_seconds, tenant
        self.ap2_key = ap2_key
        self._facilitator = x402.Facilitator(facilitator, timeout=timeout)
        self._db = None

    def bind(self, db) -> None:
        """Give the gate the database for the replay store and the audit log."""
        self._db = db

    def units(self, amount: str) -> int:
        """A price such as "0.01" as integer atomic units. Floats are refused."""
        if type(amount) is not str:
            raise TypeError("Give the price as a string such as \"0.01\"")
        try:
            value = Decimal(amount)
        except InvalidOperation:
            raise ValueError("The price is not a decimal number") from None
        scaled = value.scaleb(self.decimals)
        if not value.is_finite() or value <= 0 or scaled != scaled.to_integral_value() or scaled > MAX_AMOUNT:
            raise ValueError("The price must be positive and exact in the asset's decimals")
        return int(scaled)

    async def charge(self, operation: str, units: int, run) -> Reply:
        request = current_request()
        if request is None:
            raise PaymentRequired("A paid operation is served over HTTP only.")
        if self._db is None:
            raise StartupError("Call PaymentGate.bind(db) at startup before serving paid operations.")
        url = f"{self.base_url}{request.path}"
        terms = x402.requirements(network=self.network, asset=self.asset, pay_to=self.pay_to,
                                  amount=units, timeout=self.max_seconds)
        header = request.header(x402.PAYMENT_HEADER)
        if header is None:
            return await self._refuse(operation, "", units, 402, "E_PAYMENT_REQUIRED", "Send a payment.", terms, url)
        try:
            payload = x402.decode(header)
            if not x402.same_terms(payload.get("accepted"), terms):
                raise x402.Refused("E_PAYMENT_TERMS", "The payment is for other terms.")
            replay = x402.replay_basis(payload)
            claims, mandate = self._mandate(request, operation, units)
        except x402.Refused as error:
            return await self._refuse(operation, "", units, 402, error.code, error.message, terms, url)
        payer = str(claims.get("sub") or "anonymous") if claims else "anonymous"
        body = {"x402Version": x402.VERSION, "paymentPayload": payload, "paymentRequirements": terms}
        try:
            answer = await self._facilitator.verify(body)
        except Unavailable:
            return await self._refuse(operation, payer, units, 503, "E_UNAVAILABLE",
                                      "The payment service did not answer. Try again later.", terms, url)
        if answer.get("isValid") is not True:
            reason = str(answer.get("invalidReason", "invalid"))[:200]
            return await self._refuse(operation, str(answer.get("payer") or payer), units, 402,
                                      "E_PAYMENT_INVALID", f"The payment is not valid: {reason}", terms, url)
        payer = str(answer.get("payer") or payer)[:256]
        receipt_id = hashlib.sha256(replay.encode("utf-8")).hexdigest()
        if not await self._claim(receipt_id, operation, payer, units, mandate):
            code, message = "E_PAYMENT_REPLAY", "This payment was already used."
            if mandate is not None and not await self._claimed(receipt_id):
                code, message = "E_MANDATE_REPLAY", "This mandate was already used."
            return await self._refuse(operation, payer, units, 402, code, message, terms, url)
        result = await run()
        reply = as_reply(result)
        if reply.status >= 400:
            return reply
        # Settle moves money, so the command must not run again after it.
        outside("payment")
        try:
            # Marked before the money moves, so a crash or a cancel during settle leaves a trace.
            await self._status(receipt_id, "settling")
        except Exception:
            log.exception("payment %s: the claim could not be marked before settle", receipt_id[:16])
            return Reply.json({"error": {"code": "E_UNAVAILABLE", "message": (
                "The payment could not be recorded, so nothing was charged. Try again later "
                "with a new payment.")}}, status=503)
        try:
            settled = await self._facilitator.settle(body)
        except Unavailable:
            settled = None
        success = settled.get("success") if settled is not None else None
        if success is not True and success is not False:
            # A timeout, an error or an answer that says neither: the facilitator may have
            # settled. Asking for a new payment here could charge the client twice.
            await self._record(receipt_id, "settle_unknown", "payment.unsettled", payer, operation, units,
                               "settle_unknown")
            return Reply.json({"error": {"code": "E_PAYMENT_UNKNOWN", "message": (
                "The payment service did not confirm the payment. Do not pay again: "
                "the owner checks it on the network.")}}, status=503)
        if success is False:
            reason = str(settled.get("errorReason", "not_settled"))[:200]
            await self._record(receipt_id, "settle_failed", "payment.unsettled", payer, operation, units, reason)
            return Reply.json({"x402Version": x402.VERSION, "error": f"Settlement failed: {reason}",
                               "resource": {"url": url}, "accepts": [terms]}, status=402,
                              headers=((x402.REQUIRED_HEADER, x402.encode(terms)),))
        transaction = str(settled.get("transaction", ""))[:200]
        await self._record(receipt_id, "settled", "payment.served", payer, operation, units, "settled",
                           transaction)
        receipt = {"success": True, "transaction": transaction,
                   "network": self.network, "payer": payer}
        return reply.with_header(x402.RESPONSE_HEADER, x402.encode(receipt))

    def _mandate(self, request, operation: str, units: int) -> tuple[dict, str | None]:
        """The claims and the id of the mandate, or nothing when the gate asks for none."""
        if self.ap2_key is None:
            return {}, None
        token = request.header(ap2.HEADER)
        checkout = {"operation": operation, "amount": str(units), "asset": self.asset,
                    "network": self.network, "payTo": self.pay_to}
        claims = ap2.verify_mandate(token or "", public_key_pem=self.ap2_key, checkout=checkout,
                                    now=int(time.time()))
        return claims, ap2.mandate_id(token)

    async def _claim(self, receipt_id: str, operation: str, payer: str, units: int,
                     mandate: str | None) -> bool:
        now = datetime.now(UTC)
        row = PaymentReceipt(id=receipt_id, network=self.network, asset=self.asset, operation=operation[:256],
                             payer=payer, amount=str(units), status="claimed",
                             created_at=now.isoformat(), expires_at=(now + timedelta(seconds=self.max_seconds)).isoformat(),
                             tenant=None if mandate is None else self.tenant, mandate=mandate)
        try:
            with apart():
                await self._db.add(row)
        except (Conflict, DatabaseError) as error:
            if isinstance(error, DatabaseError) and error.code != "23505":
                raise
            return False
        return True

    async def _claimed(self, receipt_id: str) -> bool:
        with apart():
            return await self._db.find(PaymentReceipt, receipt_id, fresh=True) is not None

    async def _status(self, receipt_id: str, status: str) -> None:
        with apart():
            row = await self._db.find(PaymentReceipt, receipt_id, fresh=True)
            if row is None:
                # Without its claim a payment is not served.
                raise DatabaseError(f"the claim {receipt_id} is gone")
            await self._db.update(row, status=status)

    async def _record(self, receipt_id: str, status: str, action: str, payer: str, operation: str,
                      units: int, reason: str, transaction: str = "") -> None:
        """The claim's status and the audit row after settle. Money may have moved, so a
        failure here is logged for the owner and does not change the answer."""
        written = audited = False
        try:
            async with asyncio.timeout(RECORD_SECONDS):
                written = await _tried_again(lambda: self._status(receipt_id, status))
                audited = await _tried_again(lambda: self._log(action, payer, operation, units, reason))
        except TimeoutError:
            pass
        finally:
            # Also when the request is cancelled: the log then holds what the database does not.
            if not written:
                log.error("payment %s: the status %r could not be written (transaction %r). The claim stays "
                          "'settling'. Check the payment on the network and set the status by hand, "
                          "see docs/dev/payments.md", receipt_id, status, transaction)
            if not audited:
                log.error("payment %s: the audit row %r is missing (status %r, transaction %r)",
                          receipt_id, action, status, transaction)

    async def _log(self, action: str, payer: str, operation: str, units: int, reason: str) -> None:
        with apart():
            await self._audit(action, payer, operation, units, reason)

    async def _audit(self, action: str, payer: str, operation: str, units: int, reason: str) -> None:
        await audit.record(self._db, tenant=self.tenant, actor=payer[:256] or "anonymous", action=action,
                           target=operation[:512], detail={"amount": str(units), "network": self.network,
                                                           "reason": reason})

    async def _refuse(self, operation, payer, units, status, code, message, terms, url) -> Reply:
        if self._db is not None:
            await self._log("payment.refused", payer, operation, units, code)
        headers = ((x402.REQUIRED_HEADER, x402.encode(terms)),)
        return Reply.json(x402.required_body(terms, url, message), status=status, headers=headers)

async def _tried_again(write) -> bool:
    """Runs a database write, again after each wait while it fails."""
    for wait in (*RECORD_WAITS, None):
        try:
            await write()
            return True
        except Exception:
            if wait is None:
                log.exception("a payment write failed %d times", len(RECORD_WAITS) + 1)
                return False
            await asyncio.sleep(wait)


def paid(gate: PaymentGate, amount: str):
    """Charge `amount` per call of an async operation. Place it under `@query` or `@command`."""

    def wrap(operation):
        if not inspect.iscoroutinefunction(operation):
            raise TypeError("@paid needs an async operation")
        units = gate.units(amount)
        name = operation.__qualname__

        @functools.wraps(operation)
        async def run(*args, **kwargs):
            return await gate.charge(name, units, lambda: operation(*args, **kwargs))

        run.__vector_paid__ = True  # read by web/wiring.py: the request must reach the gate

        return run

    return wrap
