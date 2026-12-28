//! The two web paths, and what they share with the command.

use std::sync::Arc;

use tokio::sync::OnceCell;
use v2_sdk::{Args, Ask, Call, Error, Host, Level, Reply, Val, Work};

use crate::route::{self, Route};
use crate::security::Auth;
use crate::settings::Config;
use crate::{document, page};

const ROUTES: usize = 0;
const EVENTS: usize = 1;
const AUTH: usize = 2;

pub struct State {
    pub(crate) config: Config,
    routes: Ask,
    events: Ask,
    auth: Ask,
    host: Host,
    /// The document, made at the first request after the app is ready.
    document: OnceCell<Arc<[u8]>>,
}

impl State {
    pub(crate) fn new(config: Config, host: &Host) -> Result<Self, Error> {
        Ok(Self {
            config,
            routes: host.uses().ask(ROUTES)?,
            events: host.uses().ask(EVENTS)?,
            auth: host.uses().ask(AUTH)?,
            host: *host,
            document: OnceCell::new(),
        })
    }

    /// The routes of the app. Empty is an error, so that no empty file is made.
    pub(crate) async fn routes(&self) -> Result<Vec<Route>, Error> {
        let answer = match self.routes.ask(Val::list(["once", "answers", "places", "page"].map(Val::from))).await? {
            Reply::Value(answer) => answer,
            _ => Val::Null,
        };
        let routes = route::read(&answer)
            .ok_or_else(|| Error::failed("routes", "engine.routes/1 answered in an unknown form. Update vector2api."))?;
        if routes.is_empty() {
            return Err(Error::failed("no_routes", "the engine lists no routes, so there is nothing to describe."));
        }
        Ok(routes)
    }

    pub(crate) async fn events(&self) -> Result<Val, Error> {
        match self.events.ask(Val::list([])).await? {
            Reply::Value(events) => Ok(events),
            _ => Err(Error::failed("events", "engine.events/1 answered in an unknown form. Update vector2api.")),
        }
    }

    /// The ways to sign in to the app.
    pub(crate) async fn auth(&self) -> Result<Auth, Error> {
        let facts = match self.auth.ask(Val::list([])).await? {
            Reply::Value(Val::Text(facts)) => serde_json::from_str(&facts).ok(),
            _ => None,
        };
        let facts = facts.ok_or_else(|| Error::failed("auth", "engine.auth/1 answered in an unknown form. Update vector2api."))?;
        Ok(Auth::read(&facts))
    }

    async fn document(&self) -> Result<&Arc<[u8]>, Error> {
        let make = || async {
            let made = document::make(&self.config, &self.routes().await?, &self.auth().await?);
            Ok(Arc::from(made.to_string().into_bytes()))
        };
        self.document.get_or_try_init(make).await
    }
}

fn not_served() -> Reply {
    Reply::Value(Val::list([Val::Int(404), Val::list([]), Val::Null]))
}

/// `openapi.json/1`: `GET /openapi.json`.
pub(crate) fn json(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        if !state.config.serve {
            return Ok(not_served());
        }
        match state.document().await {
            Ok(document) => Ok(Reply::Bytes(document.to_vec())),
            Err(error) => {
                state.host.log(Level::Error, &format!("openapi: {}", error.message()));
                Ok(Reply::Value(Val::list([Val::Int(500), Val::list([]), Val::Null])))
            }
        }
    })
}

fn header(name: &str, value: &str) -> Val {
    Val::list([Val::from(name), Val::from(value)])
}

pub(crate) fn page_reply(serve: bool) -> Reply {
    if !serve {
        return not_served();
    }
    let headers = Val::list([
        header("content-type", "text/html; charset=utf-8"),
        header("content-security-policy", &page::policy()),
        header("x-content-type-options", "nosniff"),
        header("referrer-policy", "no-referrer"),
    ]);
    Reply::Value(Val::list([Val::Int(200), headers, Val::from(page::html().as_bytes().to_vec())]))
}

/// `openapi.docs/1`: `GET /docs`.
pub(crate) fn docs(state: &State, _args: Args<'_>) -> Result<Reply, Error> {
    Ok(page_reply(state.config.serve))
}
