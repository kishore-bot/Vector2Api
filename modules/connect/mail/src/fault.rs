//! How a failed send is described to the caller. The one question that matters is
//! whether the relay may have taken the message: then a second send could give two
//! mails. Only the numeric reply code and the step are given, never the relay's text
//! (it can echo an address or the content), and never the password.

use v2_sdk::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The relay will keep refusing (5xx, a rejected login, a failed certificate check).
    Permanent,
    /// The relay may work later (4xx, a timeout, a dropped connection before the end line).
    Temporary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fault {
    pub(crate) kind: Kind,
    /// True only after the end line of the data was sent and no clear answer came back.
    pub(crate) maybe_accepted: bool,
    /// Short, safe text: a step and a numeric code.
    pub(crate) text: String,
}

impl Fault {
    pub(crate) fn temporary(text: impl Into<String>) -> Self {
        Self {
            kind: Kind::Temporary,
            maybe_accepted: false,
            text: text.into(),
        }
    }

    pub(crate) fn permanent(text: impl Into<String>) -> Self {
        Self {
            kind: Kind::Permanent,
            maybe_accepted: false,
            text: text.into(),
        }
    }

    /// The error for the client. The engine gives a Python caller the code and the message
    /// only for a REFUSED answer (a FAILED one is hidden), so every send error is REFUSED.
    /// The text starts with the name: `relay_refused` and `relay_unavailable` mean nothing
    /// was sent; `relay_unknown` means the relay may have taken it.
    pub(crate) fn into_error(self) -> Error {
        if self.maybe_accepted {
            return Error::refused(
                "E_UNCERTAIN",
                format!(
                    "relay_unknown: the relay may have taken the mail ({}). Check before you send it again, or it may arrive twice",
                    self.text
                ),
            );
        }
        match self.kind {
            Kind::Permanent => Error::refused(
                "E_VALIDATION",
                format!(
                    "relay_refused: the relay refused the mail for good, nothing was sent ({}). Fix the settings or the message",
                    self.text
                ),
            ),
            Kind::Temporary => Error::refused(
                "E_UNAVAILABLE",
                format!(
                    "relay_unavailable: the relay could not take the mail now, nothing was sent ({}). It is safe to send again later",
                    self.text
                ),
            ),
        }
    }
}

/// The fault for an unexpected reply: 4xx may come back, 5xx and anything else will not.
pub(crate) fn from_reply(code: u16, step: &str) -> Fault {
    let kind = if (400..500).contains(&code) {
        Kind::Temporary
    } else {
        Kind::Permanent
    };
    Fault {
        kind,
        maybe_accepted: false,
        text: format!("the relay answered {code} to {step}"),
    }
}
