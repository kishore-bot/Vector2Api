//! One request of a `@paid` route: the checks against the own settings, then the flow.

use v2_db_use::Time;

use crate::ap2;
use crate::flow::{self, Paid, Reply};
use crate::payment;
use crate::repo::{Claim, Facilitator, Ledger, Runner};
use crate::request::Request;
use crate::settings::PaySettings;
use crate::wire::{self, hex_digest};
use crate::work::Method;

/// What the checks need of the module.
pub(crate) struct Rules<'a> {
    pub(crate) settings: &'a PaySettings,
    pub(crate) mandates: Option<&'a ap2::Key>,
}

/// Unix seconds now.
fn seconds() -> i64 {
    Time::now().0 / 1_000_000
}

/// The refusal of the method's own rules, before any payment is looked at.
pub(crate) fn allowed(method: &Method, request: &Request) -> Result<(), Reply> {
    if method.allow.is_empty() {
        return Ok(());
    }
    match &request.caller {
        None => Err(Reply::error(401, "E_UNAUTHORIZED", "this call needs a token")),
        Some(caller) if caller.permissions.contains(&method.allow) => Ok(()),
        Some(_) => Err(Reply::error(403, "E_FORBIDDEN", "your token may not call this")),
    }
}

/// Checks the payment and serves the call.
pub(crate) async fn pay<L: Ledger, F: Facilitator, R: Runner>(
    rules: &Rules<'_>,
    ledger: &L,
    facilitator: &F,
    runner: &R,
    method: &Method,
    request: &Request,
    log: &impl Fn(&str),
) -> Reply {
    let settings = rules.settings;
    let terms = wire::terms(settings, method.units);
    let url = request.url();
    let checkout = rules.mandates.map(|_| ap2::checkout_id(settings, &request.call, method.units));
    let required = |why: &str| wire::required(&terms, url, why, checkout.clone());
    let Some(header) = &request.signature else {
        return Reply::pay(402, &required("send a payment"));
    };
    if request.twice {
        return Reply::error(400, "E_PAYMENT_INVALID", "send each payment header once");
    }
    let Some(payload) = wire::decode(header) else {
        return Reply::error(400, "E_PAYMENT_INVALID", "the payment header is not base64 JSON");
    };
    // The key goes into the binding and is never stored or logged itself.
    let key = request.key.as_deref().unwrap_or("");
    if !key.is_empty() && !(16..=200).contains(&key.len()) {
        return Reply::error(400, "E_PAYMENT_INVALID", "Idempotency-Key is a random text of 16 to 200 characters");
    }
    let now = seconds();
    let refuse = |refusal: payment::Refusal| match refusal {
        payment::Refusal(400, why) => Reply::error(400, "E_PAYMENT_INVALID", why),
        payment::Refusal(status, why) => Reply::pay(status, &required(why)),
    };
    let payment = match payment::identify(&payload) {
        Ok(payment) => payment,
        Err(refusal) => return refuse(refusal),
    };
    let caller = request.caller.clone().unwrap_or_default();
    let binding = hex_digest(&[
        request.call.as_bytes(),
        request.target.as_bytes(),
        caller.tenant.as_bytes(),
        caller.user.as_bytes(),
        payment.signature.as_bytes(),
        &request.body,
        key.as_bytes(),
    ]);
    // The binding names who asks: a token proves it, also one of an app without tenants.
    let proven = !caller.tenant.is_empty() || !caller.user.is_empty() || !key.is_empty();
    // A payment that is stored is answered before any rule of today is applied to
    // it: a client that lost its answer must never be asked to pay again.
    match ledger.find(&payment.id).await {
        Ok(Some(stored)) => {
            return flow::repeat(&required("payment refused"), &binding, proven, stored);
        }
        Ok(None) => {}
        Err(error) => {
            log(&format!("payments: the payments could not be read ({})", error.code()));
            return Reply::error(503, "E_UNAVAILABLE", "the payments cannot be read now. Send the same payment later");
        }
    }
    if let Err(refusal) = payment::check(settings, &terms, &payload, now) {
        return refuse(refusal);
    }
    let mandate = match (rules.mandates, &checkout) {
        (Some(key), Some(checkout)) => {
            let token = request.mandate.as_deref().unwrap_or("");
            match ap2::verify(key, token, checkout, method.units, now) {
                Ok(id) => Some(id),
                Err(why) => return Reply::pay(402, &required(why)),
            }
        }
        _ => None,
    };
    let claim = Claim {
        id: payment.id,
        binding,
        operation: request.call.clone(),
        tenant: caller.tenant,
        user: caller.user,
        payer: payment.payer,
        amount: method.units.to_string(),
        network: settings.network.clone(),
        asset: settings.asset.clone(),
        mandate,
    };
    let paid =
        Paid { claim, terms: &terms, required: required("payment refused"), payload: &payload, input: &request.body, proven };
    flow::serve(ledger, facilitator, runner, paid, log).await
}
