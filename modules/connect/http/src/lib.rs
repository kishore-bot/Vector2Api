//! Outbound calls. Each configured entry owns its pool and admission limit.

mod config;
mod kept;
mod send;
mod token;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::Method;
use v2_sdk::{Args, Call, Error, Host, Module, Reply, Service, Val, Work};

use config::Profiles;
use send::{Answer, Outbound};
use token::Tokens;

/// The app's outgoing HTTP services.
pub struct Http;

pub struct Clients {
    profiles: HashMap<String, Arc<Endpoint>>,
    /// Only filled in a test.
    kept: kept::Kept,
}

struct Endpoint {
    base: String,
    bearer: Option<String>,
    /// The app signs in by itself (`issuer`).
    tokens: Option<Tokens>,
    timeout: Duration,
    client: Outbound,
}

impl Endpoint {
    /// One call, with the token that the login server gave. When the service refuses
    /// that token, a call that may be repeated is sent once more with a new one.
    async fn call(&self, request: Request) -> Result<Answer, Error> {
        let Request { method, path, body, key, .. } = request;
        let mut headers = vec![("accept".to_owned(), "application/json".to_owned())];
        if !body.is_empty() {
            headers.push(("content-type".to_owned(), "application/json".to_owned()));
        }
        let send = |token: Option<&str>, method, body| {
            let mut headers = headers.clone();
            headers.extend(token.map(|token| ("authorization".to_owned(), format!("Bearer {token}"))));
            self.client.send(&self.base, method, &path, headers, body, key.as_deref())
        };
        let Some(tokens) = &self.tokens else {
            return send(self.bearer.as_deref(), method, body).await;
        };
        let again = key.is_some() || send::read_method(&method);
        let token = tokens.get().await?;
        let answer = send(Some(&token), method.clone(), body.clone()).await?;
        if answer.status != 401 || !tokens.refused(&token) || !again {
            return Ok(answer);
        }
        let token = tokens.get().await?;
        send(Some(&token), method, body).await
    }
}

impl Module for Http {
    type Settings = Profiles;
    type Instance = Clients;

    const NAME: &'static str = "http";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Clients>] = &[
        Service::later("http.request/1", request),
        Service::later("http.answer/1", kept::answer),
        Service::later("http.sent/1", kept::sent),
    ];

    fn open(settings: Profiles, _: &Host) -> Result<Clients, Error> {
        let mut clients = HashMap::new();
        for (name, profile) in settings.0 {
            let endpoint = Endpoint {
                base: profile.base,
                bearer: profile.bearer,
                tokens: profile.login.map(|login| Tokens::new(login, &profile.policy)).transpose()?,
                timeout: profile.policy.timeout,
                client: Outbound::new(profile.policy)?,
            };
            clients.insert(name, Arc::new(endpoint));
        }
        Ok(Clients { profiles: clients, kept: kept::Kept::default() })
    }
}

v2_sdk::export_module!(Http);

struct Request {
    endpoint: Arc<Endpoint>,
    method: Method,
    path: String,
    body: Bytes,
    key: Option<String>,
}

fn invalid(message: &'static str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn prepare(clients: &Clients, args: Args<'_>) -> Result<Request, Error> {
    if args.len() != 5 {
        return Err(invalid("use Http.request with a typed answer"));
    }
    let endpoint = clients.profiles.get(args.text(0)?)
        .ok_or_else(|| invalid("set entry to a configured [http.NAME] profile"))?;
    let verb = args.text(1)?;
    if !matches!(verb, "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS" | "QUERY") {
        return Err(invalid("choose GET, POST, PUT, DELETE, PATCH, OPTIONS or QUERY"));
    }
    let path = args.text(2)?;
    let body = if args.is_null(3) { &[][..] } else { args.bytes(3)? };
    if path.len() > 2048 || body.len() > v2_client::MAX_REQUEST_BODY {
        return Err(invalid("shorten the path to 2048 bytes or the body to 16 MiB"));
    }
    let key = if args.is_null(4) {
        None
    } else {
        let key = args.text(4)?;
        if !(1..=256).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(invalid("use 1 to 256 visible ASCII characters for idempotency_key"));
        }
        Some(key.to_owned())
    };
    Ok(Request {
        endpoint: endpoint.clone(),
        method: Method::from_bytes(verb.as_bytes()).map_err(|_| invalid("use a valid method"))?,
        path: path.to_owned(),
        body: Bytes::copy_from_slice(body),
        key,
    })
}

fn request(call: Call<Clients>) -> Work {
    let prepared = call.args().and_then(|args| prepare(call.instance(), args));
    let kept = v2_sdk::test::on().then(|| call.instance().kept.clone());
    Box::pin(async move {
        let request = prepared?;
        let endpoint = request.endpoint.clone();
        if let Some(kept) = kept {
            let Request { method, path, body, key, .. } = request;
            let url = send::address(&endpoint.base, &path)?;
            let (status, answer) = kept.take(method.as_str(), &url, &body, key.as_deref())?;
            return Ok(said(status, answer));
        }
        // One limit for the token, the call and a second call.
        let answer = tokio::time::timeout(endpoint.timeout, endpoint.call(request));
        let answer = answer.await.map_err(|_| send::timeout())??;
        Ok(said(answer.status, answer.body))
    })
}

/// The engine reads the JSON into the class: once, without a copy as cells. What a
/// service that did not say yes wrote stays here.
fn said(status: u16, body: Vec<u8>) -> Reply {
    let body = if (200..300).contains(&status) { body } else { Vec::new() };
    Reply::Value(Val::list([Val::Int(status.into()), Val::from(body)]))
}
