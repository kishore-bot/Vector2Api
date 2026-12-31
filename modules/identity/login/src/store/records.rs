//! The rows, as the module sees them. What a row holds of a password, a token or
//! a code is a hash or a sealed text; none of it is printed.

use std::fmt;

/// One account.
#[derive(Clone, Default)]
pub(crate) struct Account {
    pub(crate) id: String,
    pub(crate) tenant: String,
    pub(crate) username: String,
    pub(crate) password: String,
    /// Goes up with a new password, "log out everywhere" and switching off.
    /// Older sessions then end.
    pub(crate) epoch: i64,
    pub(crate) permissions: Vec<String>,
    pub(crate) enabled: bool,
    pub(crate) confirmed: bool,
    /// Hashes of the last addresses that logged in.
    pub(crate) known: Vec<String>,
}

impl Account {
    /// Whether this account may log in and use keys.
    pub(crate) fn active(&self) -> bool {
        self.enabled && self.confirmed
    }
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account").field("id", &self.id).finish_non_exhaustive()
    }
}

/// One login on one device.
#[derive(Clone)]
pub(crate) struct Session {
    pub(crate) id: String,
    pub(crate) user: String,
    /// Hash of the newest refresh token.
    pub(crate) digest: String,
    pub(crate) epoch: i64,
    /// Ends here when it is not refreshed before: the idle limit.
    pub(crate) expires: i64,
    /// The end that no refresh moves: the total limit.
    pub(crate) ends: i64,
    /// When the person proved who they are. No refresh moves it. 0: not known.
    pub(crate) authenticated: i64,
}

/// What a rotation found: whose session, and until when it can live at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rotated {
    pub(crate) user: String,
    pub(crate) epoch: i64,
    pub(crate) ends: i64,
    pub(crate) authenticated: i64,
}

/// One logged out session: its access tokens are refused until `until`.
#[derive(Debug, Clone)]
pub(crate) struct EndedSession {
    /// The public name of the session, as the `sid` claim has it.
    pub(crate) sid: String,
    pub(crate) until: i64,
}

#[derive(Clone)]
pub(crate) struct ApiKey {
    pub(crate) id: String,
    pub(crate) user: String,
    pub(crate) digest: String,
    pub(crate) tenant: String,
    pub(crate) name: String,
    /// What the key may do, at most.
    pub(crate) cap: Vec<String>,
    /// Seconds since 1970. 0: it does not expire.
    pub(crate) expires: i64,
}

#[derive(Clone)]
pub(crate) struct Totp {
    pub(crate) sealed: String,
    pub(crate) enabled: bool,
    /// The newest time step that was used: no code works twice.
    pub(crate) last_step: i64,
    /// The epoch of the account when the secret was made: only that one turns it on.
    pub(crate) epoch: i64,
}

#[derive(Clone)]
pub(crate) struct Passkey {
    /// Hash of the credential id.
    pub(crate) id: String,
    pub(crate) user: String,
    pub(crate) name: String,
    pub(crate) algorithm: i64,
    /// Hex.
    pub(crate) public_key: String,
    pub(crate) counter: i64,
    /// Seconds since 1970.
    pub(crate) added: i64,
    /// Seconds since 1970. 0: never used to log in.
    pub(crate) last_used: i64,
}

/// What a single-use code or challenge is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Reset,
    Confirm,
    /// A passkey login. Belongs to no user yet.
    Login,
    /// A new passkey of a user without two-step login.
    Register,
    /// A new passkey of a user who gave a code of two-step login for it.
    RegisterCoded,
}

impl Purpose {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Reset => "reset",
            Self::Confirm => "confirm",
            Self::Login => "login",
            Self::Register => "register",
            Self::RegisterCoded => "register-coded",
        }
    }

    pub(crate) fn of(word: &str) -> Option<Self> {
        let all = [Self::Reset, Self::Confirm, Self::Login, Self::Register, Self::RegisterCoded];
        all.into_iter().find(|p| p.word() == word)
    }
}

/// A code or challenge that works once.
#[derive(Clone)]
pub(crate) struct Once {
    /// Hash of the code.
    pub(crate) id: String,
    /// "" for a passkey login.
    pub(crate) user: String,
    pub(crate) purpose: Purpose,
    pub(crate) epoch: i64,
    pub(crate) expires: i64,
    /// Hash of the address that asked for a passkey login, else "".
    pub(crate) address: String,
}

/// An account whose sessions ended: an access token with an older epoch is
/// refused. A deleted account has `i64::MAX`.
#[derive(Debug, Clone)]
pub(crate) struct Ended {
    pub(crate) user: String,
    /// The lowest epoch that is still good.
    pub(crate) epoch: i64,
    /// Seconds since 1970. After this no older access token lives.
    pub(crate) until: i64,
}

/// What an admin who switched two-step login off did.
pub(crate) struct Stopped {
    /// The new epoch of the account.
    pub(crate) epoch: i64,
    /// It was on, and is off now.
    pub(crate) was_on: bool,
}

/// What an admin who removed the passkeys of an account did.
pub(crate) struct Cleared {
    /// The new epoch of the account.
    pub(crate) epoch: i64,
    pub(crate) passkeys: i64,
}

/// What a password reset did.
pub(crate) struct Reset {
    pub(crate) keys_ended: i64,
    /// They stay; the person gets them to check.
    pub(crate) passkeys: Vec<Passkey>,
}

/// What adding a passkey did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Added {
    Yes,
    /// This passkey is registered already.
    Taken,
    /// The user has the most there may be.
    Full,
}
