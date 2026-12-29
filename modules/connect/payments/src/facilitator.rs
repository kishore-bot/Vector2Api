//! `/verify` and `/settle` of the facilitator of the settings, over the client of
//! the modules: HTTPS, no redirect.

use std::time::Duration;

use serde_json::Value;
use v2_client::{Client, Options, Request};
use v2_sdk::Error;

use crate::errors::internal;
use crate::repo::{Facilitator, Settled, Verified};

const MAX_ANSWER: usize = 64 * 1024;
const PENDING: &str = "settlement_pending";
const UNEXPECTED: &str = "unexpected_settle_error";

pub(crate) struct Https {
    client: Client,
    base: String,
    token: String,
}

/// Why there is no usable answer, and whether the request may have arrived.
struct Lost {
    sent: bool,
}

impl Https {
    pub(crate) fn new(base: &str, token: &str, timeout: u64) -> Result<Self, Error> {
        let time = Duration::from_secs(timeout);
        let options =
            Options { connect: time.min(Duration::from_secs(5)), first_byte: time, total: time, ..Options::default() };
        let client = Client::new(options).map_err(|error| internal(error.message()))?;
        Ok(Self { client, base: base.trim_end_matches('/').to_owned(), token: token.to_owned() })
    }

    async fn post(&self, action: &str, body: &str) -> Result<Value, Lost> {
        let unsent = |_| Lost { sent: false };
        let mut request = Request::post(format!("{}/{action}", self.base))
            .header("content-type", "application/json")
            .map_err(unsent)?;
        if !self.token.is_empty() {
            request = request.header("authorization", &format!("Bearer {}", self.token)).map_err(unsent)?;
        }
        let mut response = self
            .client
            .send(request.body(body.as_bytes().to_vec()))
            .await
            .map_err(|error| Lost { sent: error.may_have_sent() })?;
        let status = response.status();
        let bytes = response.body().read_all(MAX_ANSWER).await.map_err(|_| Lost { sent: true })?;
        // A facilitator says no with 200 and a body; anything else says nothing.
        if status != 200 {
            return Err(Lost { sent: true });
        }
        serde_json::from_slice(&bytes).map_err(|_| Lost { sent: true })
    }
}

/// A short reason of the facilitator, safe to show.
fn reason(answer: &Value, key: &str) -> String {
    let text = answer.get(key).and_then(Value::as_str).unwrap_or("not accepted");
    text.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(100).collect()
}

/// What a `/settle` answer means. Only a clear yes or no counts.
pub(crate) fn settled(answer: &Value) -> Settled {
    let transaction = answer.get("transaction").and_then(Value::as_str).unwrap_or("");
    let why = reason(answer, "errorReason");
    match answer.get("success").and_then(Value::as_bool) {
        Some(true) if why != PENDING => Settled::Yes { transaction: transaction.chars().take(200).collect() },
        // A transaction that was sent may still go through.
        Some(false) if why != PENDING && why != UNEXPECTED && transaction.is_empty() => Settled::No(why),
        _ => Settled::Unknown,
    }
}

impl Facilitator for Https {
    async fn verify(&self, body: &str) -> Result<Verified, ()> {
        let answer = self.post("verify", body).await.map_err(drop)?;
        match answer.get("isValid").and_then(Value::as_bool) {
            Some(true) => Ok(Verified::Yes),
            Some(false) => Ok(Verified::No(reason(&answer, "invalidReason"))),
            None => Err(()),
        }
    }

    async fn settle(&self, body: &str) -> Settled {
        match self.post("settle", body).await {
            Ok(answer) => settled(&answer),
            // Surely not sent: no money moved.
            Err(Lost { sent: false }) => Settled::No("the payment service could not be reached".into()),
            Err(Lost { sent: true }) => Settled::Unknown,
        }
    }
}
