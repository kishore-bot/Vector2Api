//! The mail to the owner of an account when its login changes, sent behind the
//! answer and only after the change is stored. It holds no password, code, key,
//! address of the network, or name that somebody chose for a key: whoever holds a
//! session picks those names. A mail that cannot be sent leaves the change.

use std::sync::Arc;

use v2_sdk::Level;

use crate::crypto;
use crate::fault::Fault;
use crate::flows::reset::{Done, spawn_behind};
use crate::mail::Letter;
use crate::rules::lockout::Policy;
use crate::secret::Secret;
use crate::state::State;
use crate::store::Account;

/// At most 5 mails of one kind of change in a day for one account, so nobody can
/// flood a mail box. Each kind has its own count, so many harmless changes cannot
/// silence another one.
const LIMIT: Policy = Policy { free: 5, first: 86400, most: 86400 };

#[derive(Debug, Clone, Copy)]
pub(crate) enum Change {
    TwoStepOn,
    TwoStepOff,
    TwoStepOffByAdmin,
    PasskeyAdded,
    PasskeyRemoved,
    PasskeysRemovedByAdmin,
    KeyMade,
    PasswordChanged,
}

impl Change {
    /// The subject of the mail, and what happened.
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::TwoStepOn => ("Two-step login is on", "Two-step login was switched on"),
            Self::TwoStepOff => ("Two-step login is off", "Two-step login was switched off"),
            Self::TwoStepOffByAdmin => (
                "Two-step login is off",
                "An administrator switched two-step login off and logged out every device",
            ),
            Self::PasskeyAdded => ("A passkey was added", "A passkey was added"),
            Self::PasskeyRemoved => ("A passkey was removed", "A passkey was removed"),
            Self::PasskeysRemovedByAdmin => (
                "Your passkeys were removed",
                "An administrator removed every passkey and logged out every device",
            ),
            Self::KeyMade => ("An API key was made", "An API key was made"),
            Self::PasswordChanged => ("Your password was changed", "Your password was changed"),
        }
    }
}

pub(crate) fn changed(state: &Arc<State>, account: &Account, change: Change) {
    let (subject, what) = change.words();
    let advice = if state.config.reset_url.is_some() {
        "use \"forgot password\" on the website to reset your password. A reset logs out every device and ends every API key; only changing the password keeps the keys. Then remove each passkey that you do not know. If two-step login is on and you did not switch it on, ask an administrator to switch it off."
    } else {
        "change your password on the website, remove each API key and passkey that you do not know, and ask an administrator for help. An administrator can switch two-step login off."
    };
    let text = format!(
        "{what} on your account, on {}.\n\nIf it was you, there is nothing to do.\nIf it was not you: {advice}\n",
        utc(state.now())
    );
    if state.config.change_mails {
        send(state, account, what, subject, text, true);
    }
}

/// The mail after a password reset. It holds no link. It goes after every reset:
/// `change_mails` and the limit do not count, as a reset needs a mail of its own.
pub(crate) fn reset(state: &Arc<State>, account: &Account, done: &Done) {
    let mut text = format!(
        "The password of your account was changed with a reset link on {}. Every device was logged out.\nAPI keys ended: {}\n",
        utc(state.now()),
        done.api_keys_ended
    );
    if done.passkeys.is_empty() {
        text.push_str("No passkey is registered.\n");
    } else {
        text.push_str("These passkeys can still sign in. Remove each one that you do not know:\n");
        for passkey in &done.passkeys {
            let name: String = passkey.name.chars().filter(|c| !c.is_control()).collect();
            text.push_str(&format!("- \"{name}\"\n"));
        }
    }
    text.push_str(
        "\nIf it was not you: somebody can read your mail. Secure your mail account first, then use \"forgot password\" on the website, remove the passkeys you do not know and turn on two-step login. If it is on and you did not switch it on, ask an administrator to switch it off.\n",
    );
    send(state, account, "The password was reset", "Your password was changed", text, false);
}

fn send(
    state: &Arc<State>,
    account: &Account,
    what: &'static str,
    subject: &'static str,
    text: String,
    limited: bool,
) {
    let user = account.id.clone();
    // No mail module, or a username that is not a mail address.
    if state.outbox.is_none() || !account.username.contains('@') {
        (state.log)(Level::Info, &format!("login: {what} for the account {user}; no mail was sent"));
        return;
    }
    let (to, text) = (account.username.clone(), Secret::new(text));
    spawn_behind(state, move |state| async move {
        let Some(outbox) = &state.outbox else {
            return Ok(());
        };
        let key = crypto::digest_hex(&format!("change\n{what}\n{user}"));
        if limited && !state.store.attempt(&key, LIMIT, state.now()).await? {
            (state.log)(Level::Info, &format!("login: {what} for the account {user}; too many such mails today"));
            return Ok(());
        }
        let letter = Letter { to, subject, text };
        outbox.send(letter).await.map_err(|error| Fault::internal(format!("mail: {}", error.code())))
    });
}

/// Such as "2027-01-15 08:00 UTC".
pub(crate) fn utc(seconds: i64) -> String {
    let (days, left) = (seconds.div_euclid(86400), seconds.rem_euclid(86400));
    // Days since 1970 to the civil date, by eras of 400 years from 0000-03-01.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", left / 3600, left / 60 % 60)
}
