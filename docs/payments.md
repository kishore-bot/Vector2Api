# Payments (x402 and AP2)

An agent pays for one call. It gets HTTP `402` with the price, signs a payment,
and sends the call again with it. The module `payments` checks the payment,
stores it, runs your method, and only then asks the facilitator to move the money.

```sh
vector2 install payments
```

```toml
[modules]
use = ["postgres", "payments"]

[payments]
network = "eip155:84532"          # a test network; release takes main networks only
asset = "0x1111111111111111111111111111111111111111"    # your token contract
pay_to = "0x2222222222222222222222222222222222222222"   # where the money goes
token_name = "USDC"               # EIP-712 domain of the token
token_version = "2"
decimals = 6
facilitator = "https://facilitator.example"
```

```python
from vector2 import command, unit
from vector2.payments import paid


@unit
class Answers:
    @command(path="/answers")
    @paid("0.01")                     # units of the token
    async def create(self, question: str) -> str:
        return "an answer"
```

`@paid` goes on a route (`@query` or `@command`), and the client calls its own path:

```text
POST /answers
{"question": "..."}
```

The engine asks the module before the handler and tells it after. A request is checked
first, so a wrong one costs nothing. Every way to the route passes this step: a call of
a module, such as a tool of an agent, has no payment header and is answered with 402.
A `@paid` route cannot be a stream, answer a `File` or a `Download`, or have
`etag=True`: to sell a file, answer a link to it. Without `rate=` of its own it
takes 600 requests a minute from one caller, and a body of at most 64 KiB. The handler
has `work_seconds` to end; a slower one is not settled.

| Header | Direction | Holds |
| --- | --- | --- |
| `PAYMENT-REQUIRED` | 402 answer | base64 JSON `PaymentRequired` |
| `PAYMENT-SIGNATURE` | request | base64 JSON `PaymentPayload` |
| `PAYMENT-RESPONSE` | paid answer | base64 JSON with the transaction |
| `AP2-MANDATE` | request | the AP2 mandate, when `ap2_key` is set |
| `IDEMPOTENCY-KEY` | request | a random text of 16 to 200 characters, sent with the first try and with each repeat |

`@paid("0.01", allow="answers.ask")` also asks for a permission of a token. A
`public=True` route takes a token when there is one, for `allow=` and to know who
paid; its handler has no `Caller`.

## Versions followed

x402 version 2 (`specs/x402-specification-v2.md`, `specs/transports-v2/http.md`,
`specs/schemes/exact/scheme_exact_evm.md`, read on 27 December 2026). Only the
`exact` scheme with an EIP-3009 authorization on `eip155` networks. Permit2,
Solana, `/supported` and streams are not served.

AP2 0.2, as a narrow profile: a compact ES256 token with `vct` =
`mandate.payment.1`, `exp`, `transaction_id` and `payment_amount.amount` (atomic
units). `transaction_id` is the base64url SHA-256 of
`{"amount","asset","network","operation","payTo"}` of this call; the 402 names it
in `extensions.ap2`. SD-JWT, key binding, the checkout mandate and receipts are
not implemented. The specification page itself gives both `mandate.payment` and
`mandate.payment.1`; we take the second.

## Nothing is paid twice

A stored payment is answered from its row before today's price, time or settings are
looked at, so a late repeat is never asked to pay again.

A payment (network, token, payer, nonce) is a unique row, written before the
method runs. It belongs to one method, caller and body. Send the same one again:

| State of the payment | Answer |
| --- | --- |
| settled | the same answer and `PAYMENT-RESPONSE` again (only with a token or the same `Idempotency-Key`, else 409) |
| in use, or cut off by a crash | 409: do not pay again |
| settlement running at this moment, or not confirmed | 503 `E_PAYMENT_UNKNOWN`: do not pay again, send the same again in a moment or check it on the network |
| method failed, or settlement refused | 402: sign a new payment |
| used for another call, another body or another signature | 409: do not pay again |

After settlement anybody can read the payment and its signature on the chain, so
a repeat without a token must prove that it is yours: send a new random
`Idempotency-Key` with each payment, and the same one when you repeat it. Without
it a lost answer cannot be asked for again.

The method's answer (up to 64 KiB) is stored before settlement. A method that
answers 400 or more is not settled. Its database writes are committed before the
money is settled, so a refused settlement does not take them back.

Rows in `v2_payments` with state `unknown` or `settling` (older than some
minutes) need a look on the network; the log names them too. There are no automatic refunds. Do not
delete rows: they are what stops a second use, and your record of charges.

A crash can leave a row `claimed` (the method may have run), `ran` (it ran,
nothing was asked to settle) or `settling` (the money may have moved). Nothing
settles or frees it by itself. The log names such rows (id, state and age, at most
20) after the start and then once an hour. For each one:

1. Find the row by its `id`, and look on the network whether its `payer` paid its
   `amount` at about the time `made`: the same payer may pay the same price often.
2. Paid: set `state` to `settled`. Not paid: set it to `failed`, but only once the
   authorization can no longer be settled (its `validBefore`, which the client
   chose, has passed), because `failed` asks the client to sign a new payment.
3. With `claimed`, check also what the method changed. Where it changed something
   that was not paid, undo it or charge in your own way.

## Forgetting who paid

A payment is a record of charges: an export of `userdata` shows it, with the stored
answer of a settled payment, and an erase removes nothing. Set how
long the names must be kept:

```toml
[payments]
keep_days = 3650
```

An erase then notes the wish on the rows of the person, and the report says
"kept until DATE". Once a day the noted rows that are older than `keep_days`
(counted from the payment) lose the user, the payer, the receipt and the stored
answer. Amounts, method and time stay, and no row is removed. Without
`keep_days` everything stays. Run `vector2 migrate` once after an update: the
table has the new column `forget`.

## Other settings

`database` (entry of the table), `facilitator_token` (in `secrets.toml`, sent as
a bearer token), `max_seconds` (10 to 3600, default 60), `timeout` (1 to 30,
default 10), `work_seconds` (default 20; keep it under
`[limits] request_deadline`), `ap2_key` (PEM public key, P-256).

A payment must still be valid for `2 * timeout + work_seconds + 6` seconds when
it arrives (46 with the defaults), and `max_seconds` must be 10 more than that.

`release` takes `eip155:1`, `10`, `56`, `137`, `8453`, `42161` and `43114`, and
an `https` facilitator. No private key of a wallet is ever needed.

A browser client also needs CORS to allow `PAYMENT-SIGNATURE` and to expose
`PAYMENT-REQUIRED` and `PAYMENT-RESPONSE`.

Back to [start.md](start.md).
