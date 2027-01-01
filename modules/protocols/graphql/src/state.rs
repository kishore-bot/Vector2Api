//! What the instance keeps: the services it asks, and the plan made in `prepare`
//! from the routes and the known documents.

use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Ask, Call, Error, Host, Level, Reader, Reply, Val, Work};

use crate::known::{self, Known};
use crate::run::cache::Cache;
use crate::schema::{self, Route, Schema};
use crate::settings::Config;

const ROUTES: usize = 0;
const CALL: usize = 1;
const OPEN: usize = 2;
const SESSION_NEXT: usize = 3;
const SESSION_SEND: usize = 4;
const MAY_CALL: usize = 5;

/// The plan of the app.
pub(crate) struct Ready {
    pub schema: Schema,
    pub known: Known,
}

pub struct State {
    pub(crate) config: Config,
    pub(crate) host: Host,
    routes: Ask,
    pub(crate) call: Ask,
    /// `engine.open/1`: a stream route as a flow.
    pub(crate) open: Reader,
    pub(crate) next: Ask,
    pub(crate) send: Ask,
    /// `engine.may_call/1`: the login, asked before a document is read.
    pub(crate) may_call: Ask,
    pub(crate) cache: Cache,
    /// Set by `prepare`. `Err` says why GraphQL cannot be served.
    pub(crate) ready: OnceLock<Result<Arc<Ready>, String>>,
}

impl State {
    pub(crate) fn new(config: Config, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        Ok(Self {
            config,
            host: *host,
            routes: uses.ask(ROUTES)?,
            call: uses.ask(CALL)?,
            open: uses.reader(OPEN)?,
            next: uses.ask(SESSION_NEXT)?,
            send: uses.ask(SESSION_SEND)?,
            may_call: uses.ask(MAY_CALL)?,
            cache: Cache::default(),
            ready: OnceLock::new(),
        })
    }

    /// The routes of the app that `engine.call/1` can run, as `engine.routes/1`
    /// lists them.
    pub(crate) async fn routes(&self) -> Result<Vec<Route>, Error> {
        let odd = || Error::failed("routes", "engine.routes/1 answered in an unknown form. Update vector2api.");
        match self.routes.ask(Val::list([Val::from("callable")])).await? {
            Reply::Value(Val::List(rows)) => rows.into_iter().map(|row| route(row).ok_or_else(odd)).collect(),
            _ => Err(odd()),
        }
    }

    fn plan(&self, routes: &[Route]) -> Result<Ready, String> {
        let (schema, left_out) = schema::build(routes)?;
        for name in left_out {
            let why = format!("graphql: {name} has a type that GraphQL cannot say, so it is left out");
            self.host.log(Level::Warn, &why);
        }
        let known = known::load(self.config.documents_folder().as_deref(), &self.config)?;
        Ok(Ready { schema, known })
    }
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output]`.
fn route(row: Val) -> Option<Route> {
    let Val::List(cells) = row else { return None };
    let cells: [Val; 11] = cells.try_into().ok()?;
    let [number, name, method, _, read, stream, public, _, about, input, output] = cells;
    let output = match output {
        Val::Text(text) => Some(text),
        Val::Null => None,
        _ => return None,
    };
    match (number, name, method, read, stream, public, about, input) {
        (
            Val::Int(number),
            Val::Text(name),
            Val::Text(method),
            Val::Bool(read),
            Val::Bool(stream),
            Val::Bool(public),
            Val::Text(about),
            Val::Text(input),
        ) => Some(Route { number, name, method, read, stream, public, about, input, output }),
        _ => None,
    }
}

/// `graphql.prepare/1`. A wrong plan is kept, not raised: `vector2 graphql
/// schema` has to run also then. The server start asks `graphql.paths/1`.
pub(crate) fn prepare(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let routes = state.routes().await?;
        let _ = state.ready.set(state.plan(&routes).map(Arc::new));
        Ok(Reply::Nothing)
    })
}

/// `graphql.paths/1`: `POST` and `GET` of the path.
pub(crate) fn paths(state: &State, _: Args<'_>) -> Result<Reply, Error> {
    match state.ready.get() {
        Some(Ok(_)) => {}
        Some(Err(why)) => return Err(Error::refused("bad_schema", why.clone())),
        None => return Err(Error::failed("not_ready", "GraphQL was not prepared")),
    }
    let pair = |key: &str, value: Val| Val::list([Val::from(key), value]);
    let max = i64::try_from(state.config.max_body()).unwrap_or(i64::MAX);
    let rows = ["POST", "GET"].map(|method| {
        let options = Val::list([
            pair("headers", Val::list([Val::from("content-type")])),
            // Without a caller every route itself refuses, with its own class.
            pair("public", Val::Bool(true)),
            pair("max_body", Val::Int(max)),
        ]);
        let path = Val::from(state.config.path.as_str());
        Val::list([Val::from(method), path, Val::from("graphql.http/1"), options])
    });
    Ok(Reply::Value(Val::list(rows)))
}
