//! In a test no call leaves the computer. The test says the answers
//! (`http.answer/1`) and reads the calls that were made (`http.sent/1`).

use std::sync::{Arc, Mutex, PoisonError};

use http::Uri;
use serde_json::{Value, json};
use v2_sdk::{Call, Error, Reply, Val, Work};

use crate::Clients;

/// The most answers, and the most calls, that are kept.
const MOST: usize = 1000;

struct Given {
    method: String,
    url: String,
    status: u16,
    body: Vec<u8>,
}

#[derive(Default)]
struct Lists {
    given: Vec<Given>,
    made: Vec<Value>,
}

#[derive(Clone, Default)]
pub(crate) struct Kept(Arc<Mutex<Lists>>);

impl Kept {
    /// A later answer for the same call takes the place of the earlier one.
    fn give(&self, method: &str, url: &str, status: u16, body: Vec<u8>) -> Result<(), Error> {
        let url = url.parse::<Uri>().ok().filter(|uri| uri.host().is_some()).map(|uri| uri.to_string());
        let url = url.ok_or_else(|| crate::invalid("give the whole address, such as https://api.example.com/orders"))?;
        let mut lists = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lists.given.retain(|one| one.method != method || one.url != url);
        if lists.given.len() == MOST {
            return Err(crate::invalid("at most 1000 answers in one test"));
        }
        lists.given.push(Given { method: method.to_owned(), url, status, body });
        Ok(())
    }

    /// Keeps the call, and answers it as the test said.
    pub(crate) fn take(&self, method: &str, url: &str, body: &[u8], key: Option<&str>) -> Result<(u16, Vec<u8>), Error> {
        let mut lists = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let found = lists.given.iter().find(|one| one.method == method && one.url == url);
        let answer = found.map(|one| (one.status, one.body.clone()));
        if lists.made.len() < MOST {
            let status = answer.as_ref().map(|(status, _)| *status);
            let body = (!body.is_empty()).then(|| String::from_utf8_lossy(body).into_owned());
            lists.made.push(json!({ "method": method, "url": url, "body": body, "key": key, "status": status }));
        }
        answer.ok_or_else(|| {
            Error::refused(
                "E_UNAVAILABLE",
                format!(
                    "no answer for {method} {url} in this test, and nothing is sent out. Write before the call: \
                     await client.answer(\"{method}\", \"{url}\", Reply(json=...))"
                ),
            )
        })
    }
}

/// `http.answer/1` `[method, url, status, body BYTES]`. Private, for `testing`.
pub(crate) fn answer(call: Call<Clients>) -> Work {
    let done = call.args().and_then(|args| {
        let status = u16::try_from(args.int(2)?).ok().filter(|status| (100..600).contains(status));
        let status = status.ok_or_else(|| crate::invalid("the status is from 100 to 599"))?;
        call.instance().kept.give(args.text(0)?, args.text(1)?, status, args.bytes(3)?.to_vec())
    });
    Box::pin(async move { done.map(|()| Reply::Nothing) })
}

/// `http.sent/1`: the calls as JSON. Private, for `testing`.
pub(crate) fn sent(call: Call<Clients>) -> Work {
    let lists = call.instance().kept.0.lock().unwrap_or_else(PoisonError::into_inner);
    let calls = Value::Array(lists.made.clone()).to_string().into_bytes();
    drop(lists);
    Box::pin(async move { Ok(Reply::Value(Val::from(calls))) })
}
