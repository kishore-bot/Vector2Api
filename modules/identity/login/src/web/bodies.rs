//! The bodies of the routes. A wrong body is never repeated in an answer or a log.

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::fault::Fault;
use crate::secret::Secret;
use crate::web::request::Request;

/// Only JSON: a form of another website cannot send that without asking first.
pub(crate) fn read<T: DeserializeOwned>(request: &Request<'_>) -> Result<T, Fault> {
    let kind = request.content_type.unwrap_or("").split(';').next().unwrap_or("").trim();
    if !kind.eq_ignore_ascii_case("application/json") {
        return Err(Fault::Unreadable("send content-type: application/json".into()));
    }
    serde_json::from_slice(request.body).map_err(|error| {
        // A field that is missing or of another kind was read and breaks a rule.
        if error.is_data() {
            return Fault::invalid("the body is not the JSON that this route takes");
        }
        let (line, column) = (error.line(), error.column());
        Fault::Unreadable(format!("the body is not valid JSON (line {line}, column {column})"))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Credentials {
    pub(crate) username: String,
    pub(crate) password: Secret,
    /// Of the authenticator app, or a recovery code.
    #[serde(default)]
    pub(crate) code: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewAccount {
    pub(crate) username: String,
    pub(crate) password: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Confirm {
    pub(crate) token: Secret,
    pub(crate) password: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Refresh {
    /// Left out when the token is in the cookie.
    #[serde(default)]
    pub(crate) refresh_token: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasswordChange {
    pub(crate) old: Secret,
    pub(crate) new: Secret,
    /// Needed with two-step login: of the app, or a recovery code.
    #[serde(default)]
    pub(crate) code: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forgot {
    pub(crate) username: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Password {
    pub(crate) password: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasswordMaybeCode {
    pub(crate) password: Secret,
    /// Needed with two-step login: of the app, or a recovery code.
    #[serde(default)]
    pub(crate) code: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeyRequest {
    pub(crate) name: String,
    pub(crate) password: Secret,
    /// Needed with two-step login: of the app, or a recovery code.
    #[serde(default)]
    pub(crate) code: Secret,
    #[serde(default)]
    pub(crate) permissions: Vec<String>,
    #[serde(default)]
    pub(crate) expires_in: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Code {
    pub(crate) code: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasswordAndCode {
    pub(crate) password: Secret,
    pub(crate) code: Secret,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewPasskey {
    pub(crate) name: String,
    pub(crate) client_data: String,
    pub(crate) attestation: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PasskeyLogin {
    pub(crate) credential_id: String,
    pub(crate) client_data: String,
    pub(crate) authenticator_data: String,
    pub(crate) signature: String,
}
