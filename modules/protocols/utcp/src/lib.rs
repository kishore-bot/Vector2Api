//! Experimental UTCP v1.1 HTTP tool discovery and explicit calls to fixed paths.

mod config;
mod export;
mod manual;

use std::time::Duration;

use serde_json::Value;
use v2_client::{Client, Options, Request};
use v2_sdk::{Args, Call, Error, Host, Module, Reply, Service, Val, Work};

use config::{Config, NAME};

const MAX_ARGUMENTS: usize = 16 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;

struct State {
    config: Config,
    client: Option<Client>,
}

struct Utcp;

impl Module for Utcp {
    type Instance = State;
    type Settings = Config;
    const NAME: &'static str = NAME;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const RUNNING: usize = 32;
    const WAITING: usize = 64;
    const SERVICES: &'static [Service<State>] = &[
        Service::later("utcp.tools/1", list),
        Service::later("utcp.call/1", invoke),
        Service::now("utcp.manual/1", export::manual),
    ];

    fn open(config: Config, _: &Host) -> Result<State, Error> {
        let client = if config.tools.is_empty() {
            None
        } else {
            Some(Client::new(limits()).map_err(|_| unavailable())?)
        };
        Ok(State { config, client })
    }
}

v2_sdk::export_module!(Utcp);

/// The limits of every call. Private and local addresses are refused after the
/// name lookup, whatever the origin says.
fn limits() -> Options {
    Options {
        first_byte: Duration::from_secs(5), total: Duration::from_secs(5),
        refuse_private: true, max_hosts: 1, max_per_host: 4, ..Options::default()
    }
}

fn unavailable() -> Error {
    Error::refused("E_UNAVAILABLE", "The remote UTCP service could not be read.")
}

fn forbidden() -> Error {
    Error::refused("E_FORBIDDEN", "This caller may not use this UTCP service or tool.")
}

/// The tenant and the permission that the settings name, and a user.
fn may_use<'a>(config: &Config, tenant: &str, user: &str, mut permissions: impl Iterator<Item = &'a str>) -> bool {
    !user.is_empty() && !tenant.is_empty() && tenant == config.tenant
        && permissions.any(|one| one == config.permission)
}

fn permitted<'a>(state: &'a State, args: Args<'_>) -> Result<&'a Client, Error> {
    let asker = args.list(0).map_err(|_| forbidden())?;
    let (tenant, user, rights) = (asker.text(1)?, asker.text(2)?, asker.list(3)?);
    let held = (0..rights.len()).filter_map(|at| rights.text(at).ok());
    if !may_use(&state.config, tenant, user, held) {
        return Err(forbidden());
    }
    state.client.as_ref().ok_or_else(forbidden)
}

async fn read(state: &State, client: &Client, mut request: Request) -> Result<Vec<u8>, Error> {
    let wrong = |_| unavailable();
    request = request.header("accept", "application/json").map_err(wrong)?;
    if let Some(token) = &state.config.token {
        request = request.header("authorization", &format!("Bearer {token}")).map_err(wrong)?;
    }
    let mut response = client.send(request).await.map_err(wrong)?;
    if !(200..=299).contains(&response.status()) {
        return Err(unavailable());
    }
    response.body().read_all(MAX_RESPONSE).await.map_err(wrong)
}

async fn tools(state: &State, client: &Client) -> Result<Vec<manual::Tool>, Error> {
    let bytes = read(state, client, Request::get(state.config.manual())).await?;
    manual::tools(&state.config, &bytes).ok_or_else(unavailable)
}

fn list(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let client = permitted(state, call.args()?)?;
        let tools = tools(state, client).await?;
        Ok(Reply::Value(Val::list(tools.into_iter().map(manual::Tool::cell))))
    })
}

fn invoke(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let client = permitted(state, args)?;
        let name = args.text(1)?;
        let path = state.config.tools.get(name).ok_or_else(forbidden)?;
        let bytes = arguments(args.list(2)?)?;
        let found = tools(state, client).await?;
        if !found.iter().any(|tool| tool.name == name) {
            return Err(forbidden());
        }
        let request = Request::post(format!("{}{}", state.config.origin, path))
            .header("content-type", "application/json").map_err(|_| unavailable())?.body(bytes);
        let received = read(state, client, request).await?;
        if serde_json::from_slice::<Value>(&received).is_err() {
            return Err(unavailable());
        }
        Ok(Reply::Value(Val::Bytes(received)))
    })
}

fn arguments(args: Args<'_>) -> Result<Vec<u8>, Error> {
    let invalid = || Error::refused("E_VALIDATION", "Use distinct scalar arguments totaling at most 16 KiB.");
    if args.len() > 64 {
        return Err(invalid());
    }
    let mut fields = serde_json::Map::new();
    for at in 0..args.len() {
        let pair = args.list(at)?;
        let name = pair.text(0)?;
        if !export::name(name) {
            return Err(invalid());
        }
        let Val::List(items) = pair.to_val() else { return Err(invalid()) };
        let value = match items.last().filter(|_| items.len() == 2) {
            Some(Val::Text(value)) if value.len() <= 4096 => Value::String(value.clone()),
            Some(Val::Int(value)) => Value::from(*value),
            Some(Val::Float(value)) if value.is_finite() => Value::from(*value),
            Some(Val::Bool(value)) => Value::from(*value),
            Some(Val::Null) => Value::Null,
            _ => return Err(invalid()),
        };
        if fields.insert(name.to_owned(), value).is_some() {
            return Err(invalid());
        }
    }
    let body = Value::Object(fields).to_string().into_bytes();
    if body.len() > MAX_ARGUMENTS {
        return Err(invalid());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_tenant_with_the_permission_may_use_the_service() {
        let config = Config { tenant: "orders".into(), permission: "catalog:read".into(), ..Config::default() };
        assert!(may_use(&config, "orders", "ann", ["catalog:read"].into_iter()));
        assert!(!may_use(&config, "other", "ann", ["catalog:read"].into_iter()));
        assert!(!may_use(&config, "orders", "ann", ["catalog:write"].into_iter()));
        assert!(!may_use(&config, "orders", "", ["catalog:read"].into_iter()));
    }

    #[tokio::test]
    async fn an_origin_on_an_inner_address_is_refused_before_any_connection() {
        let client = Client::new(limits()).expect("client");
        for url in ["https://127.0.0.1/utcp", "https://10.0.0.1/utcp", "https://169.254.169.254/latest", "https://localhost/utcp"] {
            let Err(error) = client.send(Request::get(url)).await else { panic!("{url} was called") };
            // Not the "connection refused" of a port where nobody listens.
            assert!(error.to_string().contains("private"), "{url}: {error}");
        }
    }
}
