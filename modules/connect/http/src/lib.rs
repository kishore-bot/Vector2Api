//! Outbound calls. Each configured entry owns its pool and admission limit.

mod config;
mod send;

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use http::Method;
use v2_sdk::{Args, Call, Error, Host, Module, Reply, Service, Val, Work};

use config::Profiles;
use send::Outbound;

/// The app's outgoing HTTP services.
pub struct Http;

pub struct Clients(HashMap<String, Arc<Endpoint>>);

struct Endpoint {
    base: String,
    bearer: Option<String>,
    client: Outbound,
}

impl Module for Http {
    type Settings = Profiles;
    type Instance = Clients;

    const NAME: &'static str = "http";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<Clients>] = &[Service::later("http.request/1", request)];

    fn open(settings: Profiles, _: &Host) -> Result<Clients, Error> {
        let mut clients = HashMap::new();
        for (name, profile) in settings.0 {
            let endpoint = Endpoint {
                base: profile.base,
                bearer: profile.bearer,
                client: Outbound::new(profile.policy)?,
            };
            clients.insert(name, Arc::new(endpoint));
        }
        Ok(Clients(clients))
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
    let endpoint = clients.0.get(args.text(0)?)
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
    Box::pin(async move {
        let Request { endpoint, method, path, body, key } = prepared?;
        let mut headers = vec![("accept".into(), "application/json".into())];
        if !body.is_empty() {
            headers.push(("content-type".into(), "application/json".into()));
        }
        if let Some(token) = &endpoint.bearer {
            headers.push(("authorization".into(), format!("Bearer {token}")));
        }
        let answer = endpoint.client.send(&endpoint.base, method, &path, headers, body, key.as_deref()).await?;
        // The engine reads the JSON into the class: once, without a copy as cells.
        Ok(Reply::Value(Val::list([Val::Int(answer.status.into()), Val::from(answer.body)])))
    })
}
