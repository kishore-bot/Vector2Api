//! What the instance keeps: the services it asks, and the plan made in `prepare`
//! from the routes and the committed file.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Ask, Call, Error, Host, Level, Reader, Reply, Val, Work};

use crate::codec::Codec;
use crate::model::{self, Route};
use crate::numbers;
use crate::settings::Config;
use crate::{health, wire};

const ROUTES: usize = 0;
const CALL: usize = 1;
const OPEN: usize = 2;
const MAY_CALL: usize = 3;

/// The plan of the app.
pub(crate) struct Ready {
    pub codec: Codec,
    /// From the path of an RPC to its place in the methods.
    pub paths: HashMap<String, usize>,
}

pub struct State {
    pub(crate) config: Config,
    pub(crate) host: Host,
    routes: Ask,
    pub(crate) call: Ask,
    pub(crate) open: Reader,
    /// `engine.may_call/1`: the login, asked before a message is read.
    pub(crate) may_call: Ask,
    /// Set by `prepare`. `Err` says why gRPC cannot be served.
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
            may_call: uses.ask(MAY_CALL)?,
            ready: OnceLock::new(),
        })
    }

    /// The routes of the app as `engine.routes/1` lists them. With `callable`
    /// only those that `engine.call/1` can run.
    pub(crate) async fn routes(&self, callable: bool) -> Result<Vec<Route>, Error> {
        let odd = || Error::failed("routes", "engine.routes/1 answered in an unknown form. Update vector2api.");
        let asked = callable.then(|| Val::from("callable"));
        match self.routes.ask(Val::list(asked)).await? {
            Reply::Value(Val::List(rows)) => rows.into_iter().map(|row| route(row).ok_or_else(odd)).collect(),
            _ => Err(odd()),
        }
    }

    /// `every` also has the routes that no call can run: a file that was written
    /// while they were offered still fits.
    fn plan(&self, routes: &[Route], every: &[Route]) -> Result<Ready, String> {
        let (api, left_out) = model::build(routes)?;
        for name in left_out {
            self.host.log(Level::Warn, &format!("grpc: {name} has no gRPC name, so it is not offered over gRPC"));
        }
        let file = self.config.file();
        let again = "Run vector2 grpc proto, look at the change and commit the file.";
        let text = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}. {again}", self.config.proto))?;
        let old = numbers::parse(&text).map_err(|why| {
            format!("{}: {why}. Take the last committed file back, then run vector2 grpc proto.", self.config.proto)
        })?;
        let fits = |api: &model::Api| numbers::merge(api, &self.config.package, &old) == old;
        if !fits(&api) && !model::build(every).is_ok_and(|(every, _)| fits(&every)) {
            return Err(format!("{} does not fit the app. {again}", self.config.proto));
        }
        let package = &self.config.package;
        let paths = api
            .methods
            .iter()
            .enumerate()
            .map(|(at, method)| (format!("/{package}.{}/{}", method.service, method.name), at))
            .collect();
        Ok(Ready { codec: Codec::new(api, &old)?, paths })
    }
}

/// `[number, name, method, path, read, stream, public, allow, about, input, output]`.
fn route(row: Val) -> Option<Route> {
    let Val::List(cells) = row else { return None };
    let cells: [Val; 11] = cells.try_into().ok()?;
    let [number, name, _, _, _, stream, public, _, _, input, output] = cells;
    match (number, name, stream, public, input, output) {
        (Val::Int(number), Val::Text(name), Val::Bool(stream), Val::Bool(public), Val::Text(input), output) => {
            let output = match output {
                Val::Text(text) => Some(text),
                Val::Null => None,
                _ => return None,
            };
            Some(Route { number, name, stream, public, input, output })
        }
        _ => None,
    }
}

/// `grpc.prepare/1`. A wrong plan is kept, not raised: `vector2 grpc proto` has
/// to run while the file does not fit. The server start asks `grpc.paths/1`.
pub(crate) fn prepare(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let (routes, every) = (state.routes(true).await?, state.routes(false).await?);
        let _ = state.ready.set(state.plan(&routes, &every).map(Arc::new));
        Ok(Reply::Nothing)
    })
}

/// `grpc.paths/1`: one path for each method, and the health check.
pub(crate) fn paths(state: &State, _: Args<'_>) -> Result<Reply, Error> {
    let ready = match state.ready.get() {
        Some(Ok(ready)) => ready,
        Some(Err(why)) => return Err(Error::refused("bad_proto", why.clone())),
        None => return Err(Error::failed("not_ready", "gRPC was not prepared")),
    };
    let mut found: Vec<&str> = ready.paths.keys().map(String::as_str).collect();
    found.sort_unstable();
    if state.config.health {
        found.push(health::CHECK);
    }
    let pair = |key: &str, value: Val| Val::list([Val::from(key), value]);
    let rows = found.into_iter().map(|path| {
        let headers = Val::list(wire::HEADERS.map(Val::from));
        let max = i64::try_from(state.config.max_message + wire::PREFIX).unwrap_or(i64::MAX);
        let options = Val::list([
            pair("headers", headers),
            // Without a caller the route itself refuses, with its own status.
            pair("public", Val::Bool(true)),
            pair("trailers", Val::Bool(true)),
            pair("max_body", Val::Int(max)),
        ]);
        Val::list([Val::from("POST"), Val::from(path), Val::from("grpc.call/1"), options])
    });
    Ok(Reply::Value(Val::list(rows)))
}
