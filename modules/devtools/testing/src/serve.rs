//! The three services. `plan` names the databases that were made new; `call` and `request` run one route through `engine.call/1`, with the
//! handle of the chosen caller, so the engine checks it as any other.

use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Ask, Call, Error, Host, Reply, Val, Work};

use crate::databases::{self, File};
use crate::input;
use crate::routes::Routes;
use crate::settings::{RUN, Settings};

const ROUTES: usize = 0;
const CALL: usize = 1;

/// The instance. `files` is None when no test client started the app.
pub struct State {
    settings: Settings,
    files: Option<Vec<File>>,
    routes: Ask,
    call: Ask,
    listed: OnceLock<Arc<Routes>>,
}

impl State {
    /// The engine opens every module before the first `prepare`, and a database
    /// module makes its driver only in `db.load/1` (`db/core/src/glue.rs`:
    /// `Glue::new` opens nothing). So the databases are checked, and for a fresh
    /// run the SQLite files are removed, before any statement, wherever `testing`
    /// stands in `use`.
    pub(crate) fn open(settings: Settings, host: &Host) -> Result<Self, Error> {
        let files = match std::env::var(RUN) {
            Ok(run) => {
                let files = databases::guard(&settings.folder, &settings.flavor)?;
                if run == "fresh" {
                    databases::remove(&files)?;
                }
                Some(files)
            }
            Err(_) => None,
        };
        let uses = host.uses();
        Ok(Self { settings, files, routes: uses.ask(ROUTES)?, call: uses.ask(CALL)?, listed: OnceLock::new() })
    }

    fn files(&self) -> Result<&[File], Error> {
        self.files.as_deref().ok_or_else(|| {
            Error::refused("E_FORBIDDEN", "only the test client may use this: vector2.testing.Client")
        })
    }

    async fn routes(&self) -> Result<Arc<Routes>, Error> {
        self.files()?;
        if let Some(routes) = self.listed.get() {
            return Ok(routes.clone());
        }
        let Reply::Value(answer) = self.routes.ask(Val::list([])).await? else {
            return Err(Error::failed("routes", "engine.routes/1 gave no list. Update vector2api"));
        };
        let routes = Arc::new(Routes::read(answer)?);
        Ok(self.listed.get_or_init(|| routes).clone())
    }

    async fn run(&self, number: i64, handle: Val, input: Vec<u8>) -> Result<Reply, Error> {
        self.call.ask(Val::list([Val::Int(number), handle, Val::Bytes(input)])).await
    }
}

/// `testing.plan/1`: `[folder, [entry, ...]]`, the entries whose SQLite files
/// are new and need their tables.
pub(crate) fn plan(state: &State, _: Args<'_>) -> Result<Reply, Error> {
    let entries = Val::list(state.files()?.iter().map(|file| Val::from(file.entry.as_str())));
    let folder = state.settings.folder.display().to_string();
    Ok(Reply::Value(Val::list([Val::from(folder.as_str()), entries])))
}

/// The handle of an asker, which arrives as `[handle, tenant, user, ...]`.
fn handle(args: &Args<'_>, at: usize) -> Result<Val, Error> {
    if args.is_null(at) {
        return Ok(Val::Null);
    }
    Ok(Val::Int(args.list(at)?.int(0)?))
}

/// `testing.call/1`: `[name, parameter names, values JSON, keywords JSON,
/// asker or NULL]`. Answers `[status, body]`.
pub(crate) fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let names = args.list(1)?;
        let names = (0..names.len()).map(|at| names.text(at).map(str::to_owned));
        let names = names.collect::<Result<Vec<_>, _>>()?;
        let state = call.instance();
        let routes = state.routes().await?;
        let route = routes.named(args.text(0)?)?;
        let input = input::of_handler(&route.input, &names, args.bytes(2)?, args.bytes(3)?)?;
        state.run(route.number, handle(&args, 4)?, input).await
    })
}

/// `testing.request/1`: `[method, path with query, body JSON or NULL, asker or
/// NULL]`. Answers `[status, body]`.
pub(crate) fn request(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let state = call.instance();
        let routes = state.routes().await?;
        let target = args.text(1)?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let (route, values) = routes.found(args.text(0)?, path)?;
        let body = (!args.is_null(2)).then(|| args.bytes(2)).transpose()?;
        let input = input::of_path(&route.input, values, query, body)?;
        state.run(route.number, handle(&args, 3)?, input).await
    })
}
