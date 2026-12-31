//! `login.command/1`: `vector2 login ...`. `[entry, folder, words, flavor]` ->
//! `[exit, text]`. No key is ever printed.

use std::sync::Arc;

use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::flows::rotate::{LEAD, LEAST_LEAD, rotate};
use crate::rules::duration;
use crate::state::State;

const USAGE: &str = "vector2 login rotate-key [--in TIME | --now]\n\
    A new key is published at once and signs after TIME (5m30s by default: give it as \"330s\").\n\
    --now: for a key that leaked. The new key signs at once, and every older access token stops.\n";
/// The longest wait before a new key signs.
const MOST_LEAD: i64 = 7 * 86400;

/// `(seconds to wait, at once)`.
pub(crate) fn parse(words: &[String]) -> Result<(i64, bool), &'static str> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["rotate-key"] => Ok((LEAD, false)),
        ["rotate-key", "--now"] => Ok((0, true)),
        ["rotate-key", "--in", time] => duration::parse(time)
            .filter(|seconds| (LEAST_LEAD..=MOST_LEAD).contains(seconds))
            .map(|seconds| (seconds, false))
            .ok_or("--in takes a time from 10s to 7d, such as 10m\n"),
        _ => Err(USAGE),
    }
}

pub(crate) async fn run(state: &State, words: &[String]) -> (i64, String) {
    let (lead, now) = match parse(words) {
        Ok(found) => found,
        Err(text) => return (2, text.to_owned()),
    };
    if let Err(error) = state.store.load().await {
        return (1, format!("the tables cannot be used: {error:?}. Run `vector2 migrate`\n"));
    }
    match rotate(state, lead, now).await {
        Err(why) => (1, format!("{why}\n")),
        Ok(_) if now => (
            0,
            "a new key signs now. Every worker takes it within 5 seconds; older access tokens stop, \
             and clients get new ones with their refresh token. When login.key was the leaked one, \
             set a new login.key at the next deploy and take login.previous out: without a login.key the app \
             does not start. Other apps with oidc keep the old public key up to their \
             refresh_interval (5 minutes): restart them now.\n"
                .into(),
        ),
        Ok(_) => {
            let early = match lead < LEAD {
                true => "\nwarning: other servers may keep the old public keys for 5 minutes",
                false => "",
            };
            (0, format!("a new key is published and signs in {lead} seconds. Nothing has to restart.{early}\n"))
        }
    }
}

pub(crate) fn command(call: Call<Arc<State>>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let list = args.list(2)?;
        let words = (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect::<Result<Vec<_>, Error>>()?;
        let (code, text) = run(call.instance(), &words).await;
        Ok(Reply::Value(Val::list([Val::Int(code), Val::from(text)])))
    })
}
