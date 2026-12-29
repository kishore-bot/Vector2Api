//! SMS by Twilio:
//! https://www.twilio.com/docs/messaging/api/message-resource#create-a-message-resource

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use v2_client::Client;
use v2_sdk::Error;

use super::http::{self, Lost};
use super::{Message, Outcome, Provider, Sending};
use crate::gateways::TwilioSettings;

pub(crate) struct Twilio {
    client: Client,
    url: String,
    authorization: String,
    sender: String,
}

impl Twilio {
    pub(crate) fn new(settings: TwilioSettings) -> Result<Self, Error> {
        let key = format!("{}:{}", settings.account, settings.token.expose());
        Ok(Self {
            client: http::client()?,
            url: format!("{}/2010-04-01/Accounts/{}/Messages.json", settings.url, settings.account),
            authorization: format!("Basic {}", STANDARD.encode(key)),
            sender: settings.sender,
        })
    }

    async fn once(&self, message: Message<'_>) -> Outcome {
        let body = http::form(&[("To", message.to), ("From", &self.sender), ("Body", message.body)]);
        let kind = "application/x-www-form-urlencoded";
        match http::post(&self.client, &self.url, Some(&self.authorization), kind, body).await {
            Ok(answer) => outcome(answer.status, answer.json()["code"].as_i64()),
            Err(Lost::NotSent) => Outcome::Later,
            Err(Lost::MaybeSent) => Outcome::Unknown,
        }
    }
}

/// The codes of https://www.twilio.com/docs/api/errors that are about the number.
fn outcome(status: u16, code: Option<i64>) -> Outcome {
    match (status, code) {
        (200..=299, _) => Outcome::Sent,
        (429, _) => Outcome::Later,
        (400, Some(21211 | 21614)) => Outcome::Refused("bad_number"),
        (400, Some(21610)) => Outcome::Refused("unsubscribed"),
        (500.., _) => Outcome::Unknown,
        _ => Outcome::Failed,
    }
}

impl Provider for Twilio {
    fn send<'a>(&'a self, message: Message<'a>) -> Sending<'a> {
        Box::pin(self.once(message))
    }
}
