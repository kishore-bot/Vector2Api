//! In a test no mail leaves the computer: the message is kept, and the test
//! client reads it with `mail.sent/1`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use serde_json::{Value, json};
use v2_sdk::{Call, Reply, Val, Work};

use crate::message::Message;
use crate::send::Mailer;

/// The most mails that are kept. The oldest goes first.
const MOST: usize = 1000;

/// The mails of this instance that a test held back.
#[derive(Clone, Default)]
pub(crate) struct Kept(Arc<Mutex<VecDeque<Value>>>);

/// What a test reads of one message.
pub(crate) fn record(message: &Message, sender: &str) -> Value {
    let attached: Vec<Value> = message
        .attachments
        .iter()
        .map(|one| {
            let data = base64::engine::general_purpose::STANDARD.encode(&one.data);
            json!([one.file_name, one.content_type, data])
        })
        .collect();
    json!({
        "sender": sender,
        "to": message.to,
        "cc": message.cc,
        "bcc": message.bcc,
        "subject": message.subject,
        "text": message.text,
        "html": message.html,
        "reply_to": message.reply_to,
        "attachments": attached,
    })
}

impl Kept {
    pub(crate) fn keep(&self, id: &str, mut record: Value) {
        record["id"] = Value::from(id);
        let mut list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if list.len() == MOST {
            list.pop_front();
        }
        list.push_back(record);
    }

    fn all(&self) -> Vec<u8> {
        let list = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Value::Array(list.iter().cloned().collect()).to_string().into_bytes()
    }
}

/// The service `mail.sent/1`: the kept mails as JSON. Private, for `testing`.
pub(crate) fn sent(call: Call<Mailer>) -> Work {
    let mails = call.instance().kept.all();
    Box::pin(async move { Ok(Reply::Value(Val::from(mails))) })
}
