//! The keys of `[notify]` for SMS and push. The token of Twilio and the key of
//! Firebase come from the vault (`vector2 secrets set notify.sms_token`).

use v2_sdk::{Error, Val};

use crate::errors::invalid;
use crate::receivers;

const TWILIO_URL: &str = "https://api.twilio.com";
const FIREBASE_URL: &str = "https://fcm.googleapis.com";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

pub(crate) const KEYS: [&str; 10] = [
    "sms_account", "sms_sender", "sms_token", "push_project", "push_client_email", "push_private_key",
    "sms_url", "push_url", "push_token_url", "flavor",
];

/// A value that never reaches a log, an error or a debug print: it has neither
/// `Debug` nor `Display`.
#[derive(Clone)]
pub(crate) struct Secret(pub(crate) String);

impl Secret {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

pub(crate) struct TwilioSettings {
    pub(crate) account: String,
    pub(crate) token: Secret,
    pub(crate) sender: String,
    pub(crate) url: String,
}

pub(crate) struct FirebaseSettings {
    pub(crate) project: String,
    pub(crate) email: String,
    pub(crate) key: Secret,
    pub(crate) url: String,
    pub(crate) token_url: String,
}

/// The values as written; "" is not written.
#[derive(Clone, Default)]
pub(crate) struct Gateways {
    flavor: String,
    sms_account: String,
    sms_sender: String,
    sms_token: String,
    push_project: String,
    push_client_email: String,
    push_private_key: String,
    sms_url: String,
    push_url: String,
    push_token_url: String,
}

/// An address on this computer.
fn local(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        url.strip_prefix(scheme).is_some_and(|rest| {
            let authority = rest.split('/').next().unwrap_or("");
            !authority.contains('@')
                && ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
                    authority.strip_prefix(host).is_some_and(|port| port.is_empty() || port.starts_with(':'))
                })
        })
    })
}

impl Gateways {
    /// Takes one key of `KEYS`.
    pub(crate) fn set(&mut self, key: &str, value: Val) -> Result<(), Error> {
        let Val::Text(text) = value else {
            return Err(invalid(format!("correct [notify] {key}: it is a text")));
        };
        let place = match key {
            "sms_account" => &mut self.sms_account,
            "sms_sender" => &mut self.sms_sender,
            "sms_token" => &mut self.sms_token,
            "push_project" => &mut self.push_project,
            "push_client_email" => &mut self.push_client_email,
            "push_private_key" => &mut self.push_private_key,
            "sms_url" => &mut self.sms_url,
            "push_url" => &mut self.push_url,
            "push_token_url" => &mut self.push_token_url,
            _ => &mut self.flavor,
        };
        *place = text;
        Ok(())
    }

    /// What can be checked without the secrets.
    pub(crate) fn check(&self) -> Result<(), Error> {
        for (url, key) in
            [(&self.sms_url, "sms_url"), (&self.push_url, "push_url"), (&self.push_token_url, "push_token_url")]
        {
            if !url.is_empty() && !(self.flavor == "dev" && local(url)) {
                return Err(invalid(format!(
                    "remove [notify] {key}: the address of the provider is fixed. Only the flavor dev may \
                     name one on this computer, for tests"
                )));
            }
        }
        // Both are parts of a URL.
        let account = &self.sms_account;
        let hex = account.strip_prefix("AC").is_some_and(|h| h.len() == 32 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        if !account.is_empty() && !hex {
            return Err(invalid("set [notify] sms_account to the account SID: AC and 32 hex digits"));
        }
        let project = &self.push_project;
        let id = (6..=63).contains(&project.len())
            && project.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !project.is_empty() && !id {
            return Err(invalid("set [notify] push_project to the id of the Firebase project"));
        }
        if !self.sms_sender.is_empty() && receivers::phone(&self.sms_sender).is_err() {
            return Err(invalid("set [notify] sms_sender to a number of the account, in E.164 form"));
        }
        Ok(())
    }

    pub(crate) fn twilio(&self) -> Result<Option<TwilioSettings>, Error> {
        if self.sms_account.is_empty() && self.sms_sender.is_empty() && self.sms_token.is_empty() {
            return Ok(None);
        }
        if self.sms_account.is_empty() || self.sms_sender.is_empty() || self.sms_token.is_empty() {
            return Err(invalid(
                "SMS needs [notify] sms_account and sms_sender, and the secret notify.sms_token",
            ));
        }
        let url = if self.sms_url.is_empty() { TWILIO_URL } else { self.sms_url.trim_end_matches('/') };
        Ok(Some(TwilioSettings {
            account: self.sms_account.clone(),
            token: Secret(self.sms_token.clone()),
            sender: self.sms_sender.clone(),
            url: url.to_owned(),
        }))
    }

    pub(crate) fn firebase(&self) -> Result<Option<FirebaseSettings>, Error> {
        let given = [&self.push_project, &self.push_client_email, &self.push_private_key];
        if given.iter().all(|value| value.is_empty()) {
            return Ok(None);
        }
        if given.iter().any(|value| value.is_empty()) {
            return Err(invalid(
                "push needs [notify] push_project and push_client_email, and the secret notify.push_private_key",
            ));
        }
        let url = if self.push_url.is_empty() { FIREBASE_URL } else { self.push_url.trim_end_matches('/') };
        let token = if self.push_token_url.is_empty() { TOKEN_URL } else { &self.push_token_url };
        Ok(Some(FirebaseSettings {
            project: self.push_project.clone(),
            email: self.push_client_email.clone(),
            key: Secret(self.push_private_key.clone()),
            url: url.to_owned(),
            token_url: token.to_owned(),
        }))
    }
}
