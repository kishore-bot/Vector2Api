//! Push by Firebase Cloud Messaging, HTTP v1:
//! https://firebase.google.com/docs/cloud-messaging/send/v1-api

use serde_json::Value;
use v2_client::Client;
use v2_sdk::Error;

use super::google::Account;
use super::http::{self, Lost};
use super::{Message, Outcome, Provider, Sending};
use crate::gateways::FirebaseSettings;

pub(crate) struct Firebase {
    client: Client,
    url: String,
    account: Account,
}

impl Firebase {
    pub(crate) fn new(settings: FirebaseSettings) -> Result<Self, Error> {
        Ok(Self {
            client: http::client()?,
            url: format!("{}/v1/projects/{}/messages:send", settings.url, settings.project),
            account: Account::new(settings.email, settings.key.expose(), settings.token_url)?,
        })
    }

    async fn once(&self, message: Message<'_>) -> Outcome {
        let Some(token) = self.account.token(&self.client).await else { return Outcome::Later };
        let body = serde_json::json!({"message": {
            "token": message.to,
            "notification": {"title": message.title, "body": message.body},
        }});
        let authorization = format!("Bearer {token}");
        let sent = http::post(&self.client, &self.url, Some(&authorization), "application/json", body.to_string());
        match sent.await {
            Ok(answer) => {
                if answer.status == 401 {
                    self.account.forget(&token).await;
                }
                outcome(answer.status, &answer.json())
            }
            Err(Lost::NotSent) => Outcome::Later,
            Err(Lost::MaybeSent) => Outcome::Unknown,
        }
    }
}

/// Only the codes that name the device say that the token is dead: a plain 404
/// or 403 may be a wrong project, and the app would remove good tokens.
fn outcome(status: u16, answer: &Value) -> Outcome {
    let details = answer["error"]["details"].as_array().map(Vec::as_slice).unwrap_or_default();
    let code = details.iter().find_map(|d| d["errorCode"].as_str()).unwrap_or("");
    let names_token = || {
        let fields = details.iter().filter_map(|d| d["fieldViolations"].as_array()).flatten();
        fields.into_iter().any(|violation| violation["field"].as_str() == Some("message.token"))
    };
    match status {
        200..=299 => Outcome::Sent,
        // Not taken: the token of the account ended, too many, or not serving.
        401 | 429 | 503 => Outcome::Later,
        404 if code == "UNREGISTERED" => Outcome::Refused("unregistered"),
        400 if names_token() => Outcome::Refused("bad_token"),
        500.. => Outcome::Unknown,
        _ => Outcome::Failed,
    }
}

impl Provider for Firebase {
    fn send<'a>(&'a self, message: Message<'a>) -> Sending<'a> {
        Box::pin(self.once(message))
    }
}
