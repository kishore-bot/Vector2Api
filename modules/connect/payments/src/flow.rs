//! The life of one paid call. The order is what keeps a payment from being used
//! twice: verify, store, run, store the answer, mark, settle, mark, answer.

use serde_json::{Value, json};

use crate::repo::{Claim, Claimed, Facilitator, Ledger, Ran, Runner, Settled, State, Stored, Verified};
use crate::wire;

/// The largest answer that is kept for a repeat of the same payment.
pub(crate) const MAX_KEPT: usize = 64 * 1024;

/// What goes back to the client: status, extra headers and a JSON body.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) status: i64,
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    pub(crate) fn error(status: i64, code: &str, message: &str) -> Self {
        let body = json!({"error": {"code": code, "message": message}}).to_string().into_bytes();
        Self { status, headers: Vec::new(), body }
    }

    /// A 402 with our terms, in the header and in the body.
    pub(crate) fn pay(status: i64, required: &Value) -> Self {
        Self {
            status,
            headers: vec![(wire::REQUIRED, wire::encode(required))],
            body: required.to_string().into_bytes(),
        }
    }
}

/// One checked call.
pub(crate) struct Paid<'a> {
    pub(crate) claim: Claim,
    pub(crate) terms: &'a Value,
    /// `PaymentRequired` for a refusal that asks to pay again.
    pub(crate) required: Value,
    pub(crate) payload: &'a Value,
    pub(crate) input: &'a [u8],
    /// The client can show later that a repeat is its own: it has a token, or it
    /// sent a secret `Idempotency-Key`, which is part of the binding.
    pub(crate) proven: bool,
}

fn facilitator_body(paid: &Paid<'_>) -> String {
    json!({"x402Version": wire::VERSION, "paymentPayload": paid.payload, "paymentRequirements": paid.terms}).to_string()
}

fn refused(required: &Value, why: &str) -> Reply {
    let mut required = required.clone();
    required["error"] = Value::from(why);
    Reply::pay(402, &required)
}

/// The same payment a second time: the stored answer or a clear refusal. Only a
/// state that surely moved no money asks for a new payment.
///
/// After settlement the whole payment stands on the chain, with its signature, so
/// anybody can send a copy of it. The stored answer goes only to a client that is
/// `proven` by more than that.
pub(crate) fn repeat(required: &Value, binding: &str, proven: bool, stored: Stored) -> Reply {
    let nothing_moved = matches!(stored.state, State::Failed | State::Refused);
    if nothing_moved {
        return refused(required, "this payment was already used");
    }
    if stored.binding != binding {
        return Reply::error(409, "E_PAYMENT_USED", "this payment belongs to another call. Do not pay again for it");
    }
    match stored.state {
        State::Settled => match (stored.answer, stored.receipt) {
            (Some(answer), Some(receipt)) if proven => {
                Reply { status: stored.status, headers: vec![(wire::RESPONSE, receipt)], body: answer.into_bytes() }
            }
            _ => Reply::error(409, "E_PAYMENT_SERVED", "this payment was settled and served. Do not pay again"),
        },
        State::Claimed | State::Ran => {
            Reply::error(409, "E_PAYMENT_IN_USE", "this payment is in use or was cut off. Do not send it again")
        }
        _ => Reply::error(
            503,
            "E_PAYMENT_UNKNOWN",
            "this payment is being settled, or it is not known if it was. Do not pay again: send the same again in a \
             moment, or check it on the network",
        ),
    }
}

/// Writes after money may have moved: tried again, then left to the log.
async fn keep<L: Ledger>(ledger: &L, id: &str, state: State, receipt: Option<&str>, log: &impl Fn(&str)) {
    for wait in [100, 500, 1000, 0] {
        match ledger.state(id, state, receipt).await {
            Ok(()) => return,
            Err(_) if wait > 0 => tokio::time::sleep(std::time::Duration::from_millis(wait)).await,
            Err(error) => log(&format!(
                "payments: payment {id} could not be marked {} ({}). Check it on the network",
                state.word(),
                error.code()
            )),
        }
    }
}

fn unavailable() -> Reply {
    Reply::error(503, "E_UNAVAILABLE", "the payment could not be recorded and nothing was charged. Try later with a new payment")
}

pub(crate) async fn serve<L: Ledger, F: Facilitator, R: Runner>(
    ledger: &L,
    facilitator: &F,
    runner: &R,
    paid: Paid<'_>,
    log: &impl Fn(&str),
) -> Reply {
    let body = facilitator_body(&paid);
    // Only a payment that was not stored comes here; the claim still settles a race.
    match facilitator.verify(&body).await {
        Ok(Verified::Yes) => {}
        // A copy of this request may have settled meanwhile, which uses the nonce up.
        Ok(Verified::No(why)) => return raced(ledger, &paid, &why).await,
        Err(()) => {
            return Reply::error(503, "E_UNAVAILABLE", "the payment service did not answer. Try again later");
        }
    }
    let id = paid.claim.id.clone();
    match ledger.claim(&paid.claim).await {
        Ok(Claimed::New) => {}
        Ok(Claimed::Seen(stored)) => {
            return repeat(&paid.required, &paid.claim.binding, paid.proven, stored);
        }
        // Two copies of one request can meet on the mandate instead of the id.
        Ok(Claimed::MandateUsed) => return raced(ledger, &paid, "this mandate was already used").await,
        Err(error) => {
            log(&format!("payments: a claim was not stored ({})", error.code()));
            return unavailable();
        }
    }
    let (status, answer) = match runner.run(paid.input).await {
        Ran::Done(status, answer) => (status, answer),
        Ran::NotRun(error) => {
            if let Err(lost) = ledger.release(&id).await {
                log(&format!("payments: payment {id} was not released ({})", lost.code()));
            }
            let status = match error.code() {
                "E_VALIDATION" => 422,
                "E_FORBIDDEN" => 403,
                "E_NOT_FOUND" => 404,
                _ => 503,
            };
            return Reply::error(status, error.code(), error.message());
        }
        Ran::Broken => {
            keep(ledger, &id, State::Failed, None, log).await;
            return Reply::error(500, "E_INTERNAL", "the call failed. Nothing was charged");
        }
    };
    if status >= 400 {
        keep(ledger, &id, State::Failed, None, log).await;
        return Reply { status, headers: Vec::new(), body: answer };
    }
    let text = (answer.len() <= MAX_KEPT).then(|| std::str::from_utf8(&answer).ok()).flatten();
    // The answer is stored before the money moves, so that a crash after it can
    // still give the answer back. `Settling` is the trace of a crash.
    if ledger.answered(&id, status, text).await.is_err() || ledger.state(&id, State::Settling, None).await.is_err() {
        log(&format!("payments: payment {id} was not marked, so it is not settled"));
        return unavailable();
    }
    match facilitator.settle(&body).await {
        Settled::Yes { transaction } => {
            let receipt = wire::encode(&json!({
                "success": true,
                "transaction": transaction,
                "network": paid.claim.network,
                "payer": paid.claim.payer,
            }));
            keep(ledger, &id, State::Settled, Some(&receipt), log).await;
            Reply { status, headers: vec![(wire::RESPONSE, receipt)], body: answer }
        }
        Settled::No(why) => {
            keep(ledger, &id, State::Refused, None, log).await;
            refused(&paid.required, &format!("settlement failed: {why}"))
        }
        Settled::Unknown => {
            keep(ledger, &id, State::Unknown, None, log).await;
            Reply::error(
                503,
                "E_PAYMENT_UNKNOWN",
                "the payment service did not confirm the payment. Do not pay again: check it on the network",
            )
        }
    }
}

/// A refusal that would ask to pay again, unless a copy of the same request was
/// stored meanwhile.
async fn raced<L: Ledger>(ledger: &L, paid: &Paid<'_>, why: &str) -> Reply {
    match ledger.find(&paid.claim.id).await {
        Ok(Some(stored)) => {
            repeat(&paid.required, &paid.claim.binding, paid.proven, stored)
        }
        Ok(None) => refused(&paid.required, why),
        Err(_) => Reply::error(503, "E_UNAVAILABLE", "the payments cannot be read now. Send the same payment later"),
    }
}
