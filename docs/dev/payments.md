# 💸 Payments (x402 and AP2)

> [!IMPORTANT]
> This add-on is **optional** and **backend only**. Nothing runs unless you add it (`vector add payments`) and mark an operation with `@paid`. Real providers, accounts and money are your later decision. The tests use a fake facilitator on localhost.

An API can charge AI agents per call. The client gets HTTP `402 Payment Required` with the price, pays with a signed payment, and retries. The server checks the payment **before** the operation runs, runs it, then settles.

| Part | Module | Spec checked |
| --- | --- | --- |
| x402 paid calls | `vector2.payments.gate`, `x402` | x402 v2 (`specs/x402-specification-v2.md`, 2026-12-22) |
| AP2 payment mandates | `vector2.payments.ap2` | AP2 v0.2 (`docs/ap2/specification.md`, 2026-12-22), narrow profile |

## 🧾 Charge an operation

```python
from dataclasses import dataclass

from vector2 import command, unit
from vector2.payments import PaymentGate, paid

payments = PaymentGate(
    facilitator="https://facilitator.example",   # any x402 facilitator URL you configure
    network="base-sepolia",
    asset="0x0000000000000000000000000000000000000001",   # the token contract
    pay_to="0x0000000000000000000000000000000000000002",  # where the money goes
)

@dataclass
class Answer:
    text: str

@unit(path="/answers")
class Answers:
    @command(public=True)
    @paid(payments, "0.01")              # the price as a string, in the asset's units
    async def create(self, question: str) -> Answer: ...
```

Call `payments.bind(db)` once at startup. The replay store and the audit log use that database. `vector db migrate` makes their tables, `payment_receipts` and `audit_rows`.

## 🔁 The flow for one call

1. No `PAYMENT-SIGNATURE` header: **402**, with the requirements in `PAYMENT-REQUIRED`. The operation does not run.
2. Wrong scheme, network, asset, payee, amount or timeout: **402**. Not run.
3. Facilitator `/verify` says invalid: **402**. Facilitator timeout or error: **503**. Not run. Fails closed.
4. The payment is claimed in PostgreSQL (`payment_receipts`). Seen before: **402** (replay).
5. The operation runs. An error or status 400+ is not settled.
6. Facilitator `/settle`: success returns the result with `PAYMENT-RESPONSE`. An answer of `success: false` **withholds** the result (402) and marks the claim `settle_failed`; no money moved. A timeout or an error may have moved the money: the result is withheld with **503** and no new terms, so the client does not pay twice, and the claim is `settle_unknown`. Check that payment on the network. The operation already ran, so **a refund is your decision**. This add-on does not refund.

Before settle the claim is marked `settling`. If that write fails, the answer is 503 and nothing is charged. An answer from `/settle` without a true or false `success` counts as a timeout.

The claim, its status and the audit rows are written in their own transactions. A paid `@command` never runs again after settle, even after a deadlock, and a failed record after settle is logged without changing the answer. A paid command cannot be `idempotent=True` and a paid operation cannot be `@cached`: both would serve a paid answer again without a payment.

A payment is known by its authorization nonce (EVM) or its signed transaction. A payload with neither, or with both, is refused (402).

Every decision is one audit row (`payment.served`, `payment.refused`, `payment.unsettled`) with the payer, amount, network and a reason code. The payment payload and the mandate are never logged.

## 🧩 AP2 mandates (optional)

Pass `ap2_key=<PEM of a P-256 public key>` to `PaymentGate`. Then each call must also send `AP2-MANDATE`, a compact ES256 JWT with `vct = "mandate.payment.1"`, `exp`, and `checkout_hash` (the SHA-256 of the checkout: operation, amount, asset, network, payee). A mandate for another cart or price, an expired one, or a bad signature is refused.

The full AP2 spec uses SD-JWT. This add-on does not implement SD-JWT disclosures, key binding, or receipts. The `AP2-MANDATE` header name is ours.

## ⚠️ Not done yet

- Settlement failure: no automatic refund.
- Expired replay rows are kept (`expires_at` is stored). A purge job is not built.
- Paid streams and paid protocol calls (JSON-RPC, A2A) are refused. Only HTTP calls are charged.
- The settlement header name `PAYMENT-RESPONSE` is not confirmed by the spec text read.

## 🔧 Add it

```bash
vector add payments     # adds the cryptography extra for AP2; x402 needs no extra
```
