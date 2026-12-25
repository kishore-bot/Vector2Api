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

Call `payments.bind(db)` once at startup. The replay store and the audit log use that database. `vector db generate` and `vector db apply` make the table `payment_receipts`.

The facilitator URL is `https`. Plain `http` is accepted only for `localhost` and other loopback addresses, for a facilitator on the same computer. A redirect follows the same rule.

## 🔁 The flow for one call

1. No `PAYMENT-SIGNATURE` header: **402**, with the requirements in `PAYMENT-REQUIRED`. The operation does not run.
2. Wrong scheme, network, asset, payee, amount or timeout: **402**. Not run.
3. Facilitator `/verify` says invalid: **402**. Facilitator timeout or error: **503**. Not run. Fails closed.
4. The payment is claimed in PostgreSQL (`payment_receipts`). Seen before: **402** (replay). With AP2, a mandate that was used before is **402** too.
5. The operation runs. An error or status 400+ is not settled.
6. Facilitator `/settle`: success returns the result with `PAYMENT-RESPONSE`. An answer of `success: false` **withholds** the result (402) and marks the claim `settle_failed`; no money moved. A timeout or an error may have moved the money: the result is withheld with **503** and no new terms, so the client does not pay twice, and the claim is `settle_unknown`. Check that payment on the network. The operation already ran, so **a refund is your decision**. This add-on does not refund.

Before settle the claim is marked `settling`. If that write fails, the answer is 503 and nothing is charged. An answer from `/settle` without a true or false `success` counts as a timeout.

The claim, its status and the audit rows are written in their own transactions. A paid `@command` never runs again after settle, even after a deadlock. A paid command cannot be `idempotent=True` and a paid operation cannot be `@cached`: both would serve a paid answer again without a payment.

A payment is known by its authorization nonce (EVM) or its signed transaction. A payload with neither, or with both, is refused (402).

Every decision is one audit row (`payment.served`, `payment.refused`, `payment.unsettled`) with the payer, amount, network and a reason code. The payment payload and the mandate are never logged.

## 🧰 Claims to finish by hand

A write that fails after settle is tried three more times, with 5 seconds for all the writes. When it still fails, or the request is cancelled meanwhile, the answer does not change, the claim stays `settling`, and the log says `payment <id>: the status 'settled' could not be written (transaction '...')`. `settle_unknown` claims need a check too. A payment in progress is also `settling` for a moment, so look only at older ones:

```sql
SELECT id, tenant, operation, payer, amount, network, asset, status, created_at
FROM payment_receipts
WHERE status IN ('settling', 'settle_unknown')
  AND created_at::timestamptz < now() - interval '10 minutes'
ORDER BY created_at;
```

Check the payment on the network, then finish the claim with what you found, `settled` or `settle_failed`:

```sql
UPDATE payment_receipts SET status = 'settled' WHERE id = '<id>' AND status IN ('settling', 'settle_unknown');
```

Do not delete a claim: it is what stops the same payment from being used again.

## ⬆️ Upgrade a `payment_receipts` table

The table has two more columns, `tenant` and `mandate`. Paid calls fail until an existing table has them, and nothing is charged meanwhile. Stop the app, make a backup, then take one of the two ways.

**You use `vector db migrate`.** A table that was made by hand is not in the history of the migrations, so `vector db` reports schema drift. Put the rows aside, let `vector db` make the table, and put them back. Start on the development database.

1. Put the rows aside:

```sql
CREATE TABLE payment_receipts_keep AS SELECT * FROM payment_receipts;
DROP TABLE payment_receipts;
```

2. Make the table. In development:

```sh
vector db generate
vector db apply
```

3. Put the rows back:

<!-- restore-sql -->
```sql
INSERT INTO payment_receipts (id, network, asset, operation, payer, amount, status, created_at, expires_at)
SELECT id, network, asset, operation, payer, amount, status, created_at, expires_at FROM payment_receipts_keep;
DROP TABLE payment_receipts_keep;
```

Then deploy the new migration file. On every other database do steps 1 and 3 the same way, and for step 2 review and approve the plan (`generate` runs in development only):

```sh
vector db inspect --flavor release      # prints --approve <digest>
vector db apply --flavor release --approve <digest>
```

**You keep your tables with your own SQL.** Add the columns:

<!-- upgrade-sql -->
```sql
ALTER TABLE payment_receipts ADD COLUMN tenant text, ADD COLUMN mandate text;
ALTER TABLE payment_receipts ADD CONSTRAINT payment_receipts_tenant_mandate_key UNIQUE (tenant, mandate);
```

## 🧩 AP2 mandates (optional)

Pass `ap2_key=<PEM of a P-256 public key>` to `PaymentGate`. Then each call must also send `AP2-MANDATE`, a compact ES256 JWT with `vct = "mandate.payment.1"`, `exp`, and `checkout_hash` (the SHA-256 of the checkout: operation, amount, asset, network, payee). A mandate for another cart or price, an expired one, or a bad signature is refused.

One mandate pays once in the gate's `tenant`, also when two calls arrive at the same time. The claim keeps a SHA-256 of the signed part of the token (header and claims). A mandate is used up when its payment is claimed, also when the operation or the settlement fails later. So every mandate needs its own claims: add a unique `jti`, or two mandates for the same checkout and the same `exp` are one mandate.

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
