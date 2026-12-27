//! In a test no text message and no push leaves the computer: each is kept, the
//! provider is not asked, and the test client reads them with `notify.sent/1`.

use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use v2_sdk::{Call, Reply, Val, Work};

use crate::core::Shared;
use crate::provider::{Message, Outcome, Provider, Sending};

/// The most messages that are kept.
const MOST: usize = 1000;

#[derive(Default)]
pub(crate) struct Kept(Mutex<Vec<Value>>);

/// Stands in the place of the provider of one way.
pub(crate) struct Keeper<'a> {
    pub(crate) kept: &'a Kept,
    pub(crate) way: &'static str,
}

impl Provider for Keeper<'_> {
    fn send<'a>(&'a self, message: Message<'a>) -> Sending<'a> {
        let mut list = self.kept.0.lock().unwrap_or_else(PoisonError::into_inner);
        if list.len() < MOST {
            list.push(json!({ "way": self.way, "to": message.to, "title": message.title, "text": message.body }));
        }
        Box::pin(std::future::ready(Outcome::Sent))
    }
}

/// `notify.sent/1`: the kept messages as JSON. Private, for `testing`.
pub(crate) fn sent(call: Call<Shared>) -> Work {
    let list = call.instance().kept.0.lock().unwrap_or_else(PoisonError::into_inner);
    let messages = Value::Array(list.clone()).to_string().into_bytes();
    drop(list);
    Box::pin(async move { Ok(Reply::Value(Val::from(messages))) })
}

#[cfg(test)]
mod tests {
    use super::{Keeper, Kept};
    use crate::provider::{Message, Outcome, Provider};

    #[tokio::test]
    async fn a_kept_message_counts_as_sent() {
        let kept = Kept::default();
        let keeper = Keeper { kept: &kept, way: "sms" };
        let sent = keeper.send(Message { to: "+491700000000", title: "", body: "tea" }).await;
        assert_eq!(sent, Outcome::Sent);
        let list = kept.0.lock().expect("kept");
        assert_eq!((list[0]["way"].as_str(), list[0]["text"].as_str()), (Some("sms"), Some("tea")));
    }
}
