//! One server: its client, its list of tools, and the two requests made to it.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use v2_client::{Client, Options, Request};

use crate::listing::{self, Listed};
use crate::protocol::{self, VERSION, header_value};
use crate::settings::Server;

/// How long a list of tools is used before it is asked for again.
const LIST_AGE: Duration = Duration::from_secs(60);
const MOST_PAGES: usize = 5;
const MOST_LIST: usize = 1 << 20;
const MOST_LISTED: usize = 500;

/// Why a request failed, and whether the server may have got it.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) why: &'static str,
    pub(crate) sent: bool,
}

fn after(why: &'static str) -> Failed {
    Failed { why, sent: true }
}

/// Every listed tool, and those that cannot be used with the reason.
#[derive(Default)]
pub(crate) struct Tools {
    pub(crate) usable: Vec<Listed>,
    pub(crate) refused: Vec<(String, &'static str)>,
}

impl Tools {
    pub(crate) fn find(&self, name: &str) -> Option<&Listed> {
        self.usable.iter().find(|tool| tool.name == name)
    }
}

pub(crate) struct Remote {
    pub(crate) server: Server,
    client: Client,
    next: AtomicU64,
    list: Mutex<Option<(Instant, Arc<Tools>)>>,
}

impl Remote {
    pub(crate) fn new(server: Server) -> Result<Self, &'static str> {
        let options = Options {
            first_byte: server.timeout,
            total: server.timeout,
            refuse_private: !server.private,
            ca_file: server.ca.clone(),
            ..Options::default()
        };
        let client = Client::new(options).map_err(|error| error.message())?;
        Ok(Self { server, client, next: AtomicU64::new(1), list: Mutex::new(None) })
    }

    async fn send(
        &self,
        method: &str,
        params: Value,
        extra: &[(String, String)],
        most: usize,
    ) -> Result<Value, Failed> {
        let id = self.next.fetch_add(1, Relaxed);
        let refused = |error: v2_client::Error| Failed { why: error.message(), sent: error.may_have_sent() };
        let mut request = Request::post(&self.server.url)
            .header("content-type", "application/json")
            .and_then(|request| request.header("accept", "application/json, text/event-stream"))
            .and_then(|request| request.header("mcp-protocol-version", VERSION))
            .and_then(|request| request.header("mcp-method", method))
            .map_err(refused)?;
        if let Some(token) = &self.server.token {
            request = request.header("authorization", &format!("Bearer {token}")).map_err(refused)?;
        }
        for (name, value) in extra {
            request = request.header(name, value).map_err(refused)?;
        }
        let body = protocol::request(id, method, params);
        let mut response = self.client.send(request.body(body)).await.map_err(refused)?;
        if response.status() != 200 {
            return Err(after("the server did not answer 200. Does it speak revision 2026-07-28?"));
        }
        let media = response.header("content-type").unwrap_or_default().to_owned();
        let body = response.body().read_all(most).await.map_err(|error| after(error.message()))?;
        protocol::answer(&media, &body, id).map_err(after)
    }

    /// The tools as the server lists them now, or as it did at most a minute ago.
    pub(crate) async fn tools(&self) -> Result<Arc<Tools>, Failed> {
        let kept = self.list.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some((_, tools)) = kept.filter(|(at, _)| at.elapsed() < LIST_AGE) {
            return Ok(tools);
        }
        let mut tools = Tools::default();
        let mut cursor: Option<String> = None;
        for _ in 0..MOST_PAGES {
            let params = cursor.as_ref().map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
            let page = self.send("tools/list", params, &[], MOST_LIST).await?;
            let listed = page["tools"].as_array().ok_or_else(|| after("the list of tools has another form"))?;
            for value in listed.iter().take(MOST_LISTED) {
                match listing::tool(value) {
                    Ok(tool) => tools.usable.push(tool),
                    Err(why) => {
                        let name = value["name"].as_str().unwrap_or("?").chars().take(128).collect();
                        tools.refused.push((name, why));
                    }
                }
            }
            cursor = page["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        let tools = Arc::new(tools);
        *self.list.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), tools.clone()));
        Ok(tools)
    }

    /// `tools/call`. The arguments are one JSON object.
    pub(crate) async fn call(&self, tool: &Listed, arguments: Value) -> Result<Value, Failed> {
        let mut headers = vec![("mcp-name".to_owned(), header_value(&tool.name))];
        headers.extend(mirrored(tool, &arguments));
        let params = json!({"name": tool.name, "arguments": arguments});
        self.send("tools/call", params, &headers, self.server.max_answer).await
    }
}

/// The `Mcp-Param-*` headers of the arguments that the tool marks.
pub(crate) fn mirrored(tool: &Listed, arguments: &Value) -> Vec<(String, String)> {
    tool.headers
        .iter()
        .filter_map(|(path, header)| {
            let value = path.iter().try_fold(arguments, |value, name| value.get(name))?;
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Bool(_) | Value::Number(_) => value.to_string(),
                _ => return None,
            };
            Some((format!("mcp-param-{}", header.to_ascii_lowercase()), header_value(&text)))
        })
        .collect()
}
