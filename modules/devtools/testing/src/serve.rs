//! The three services. `plan` names the databases that were made new; `call` and `request` run one route through `engine.call/1`, with the
//! handle of the chosen caller, so the engine checks it as any other.

use std::sync::{Arc, OnceLock};

use v2_sdk::{Args, Ask, Call, Error, Host, Reply, Val, Work};

use serde_json::json;

use crate::fuzz_form;
use crate::databases::{self, File};
use crate::input;
use crate::routes::Routes;
use crate::sent::Keepers;
use crate::settings::{FUZZ, OUTER_NET, RUN, Settings, closed_network};

const ROUTES: usize = 0;
const CALL: usize = 1;

/// The instance. `files` is None when no test client started the app.
pub struct State {
    settings: Settings,
    files: Option<Vec<File>>,
    /// A fuzz run started the app, so its two services answer.
    fuzz: bool,
    routes: Ask,
    call: Ask,
    listed: OnceLock<Arc<Routes>>,
    pub(crate) keepers: Keepers,
}

impl State {
    /// The engine opens every module before the first `prepare`, and a database
    /// module makes its driver only in `db.load/1` (`db/core/src/glue.rs`:
    /// `Glue::new` opens nothing). So the databases are checked, and for a fresh
    /// run the SQLite files are removed, before any statement, wherever `testing`
    /// stands in `use`.
    pub(crate) fn open(settings: Settings, host: &Host) -> Result<Self, Error> {
        let fuzz = std::env::var(FUZZ).ok();
        let files = match std::env::var(RUN) {
            Ok(run) if fuzz.is_some() => {
                closed_network(std::env::var(OUTER_NET).ok().as_deref())?;
                let new = run == "fresh" && fuzz.as_deref() == Some("new");
                let files = databases::guard_fuzz(&settings.folder, &settings.flavor, new)?;
                if run == "fresh" {
                    databases::remove(&files)?;
                }
                Some(files)
            }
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
        let fuzz = fuzz.is_some() && files.is_some();
        let (routes, call) = (uses.ask(ROUTES)?, uses.ask(CALL)?);
        let keepers = Keepers::open(uses)?;
        Ok(Self { settings, files, fuzz, routes, call, listed: OnceLock::new(), keepers })
    }

    pub(crate) fn flavor(&self) -> &str {
        &self.settings.flavor
    }

    pub(crate) fn files(&self) -> Result<&[File], Error> {
        self.files.as_deref().ok_or_else(|| {
            Error::refused("E_FORBIDDEN", "only the test client may use this: vector2.testing.Client")
        })
    }

    async fn routes(&self) -> Result<Arc<Routes>, Error> {
        self.files()?;
        if let Some(routes) = self.listed.get() {
            return Ok(routes.clone());
        }
        let Reply::Value(answer) = self.routes.ask(Val::list([Val::from("places")])).await? else {
            return Err(Error::failed("routes", "engine.routes/1 gave no list. Update vector2api"));
        };
        let routes = Arc::new(Routes::read(answer)?);
        Ok(self.listed.get_or_init(|| routes).clone())
    }

    fn fuzzing(&self) -> Result<&[File], Error> {
        match self.fuzz {
            true => self.files(),
            false => Err(Error::refused("E_FORBIDDEN", "only vector2 test --fuzz may use this")),
        }
    }

    /// `client`: the answer as an HTTP client gets it, else the data alone.
    async fn run(&self, number: i64, handle: Val, input: Vec<u8>, client: bool) -> Result<Reply, Error> {
        self.ask(number, handle, input, Val::Bool(client)).await
    }

    async fn ask(&self, number: i64, handle: Val, input: Vec<u8>, how: Val) -> Result<Reply, Error> {
        self.call.ask(Val::list([Val::Int(number), handle, Val::Bytes(input), how])).await
    }
}

/// `testing.plan/1`: `[folder, [entry, ...], [[entry, database], ...]]`: the
/// entries whose SQLite files are new and need their tables, and those on a
/// PostgreSQL server.
pub(crate) fn plan(state: &State, _: Args<'_>) -> Result<Reply, Error> {
    let entries = Val::list(state.files()?.iter().map(|file| Val::from(file.entry.as_str())));
    let folder = state.settings.folder.display().to_string();
    let servers = databases::servers(&state.settings.folder, &state.settings.flavor)?;
    let servers = Val::list(servers.iter().map(|(entry, name)| Val::list([Val::from(entry.as_str()), Val::from(name.as_str())])));
    Ok(Reply::Value(Val::list([Val::from(folder.as_str()), entries, servers])))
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
        let schema = input::Schema::read(&route.input, &route.places)?;
        let input = input::of_handler(&schema, &names, args.bytes(2)?, args.bytes(3)?)?;
        let reply = state.run(route.number, handle(&args, 4)?, input, false).await?;
        // The method's own names, so the client can build its classes.
        Ok(match reply {
            Reply::Value(Val::List(mut answer)) if answer.len() == 2 => {
                if let Some(Val::Bytes(body)) = answer.get(1) {
                    answer[1] = Val::Bytes(schema.answered(body));
                }
                Reply::Value(Val::List(answer))
            }
            other => other,
        })
    })
}

/// `testing.request/1`: `[method, path with query, body or NULL, headers and
/// cookies as JSON or NULL, asker or NULL, content type or NULL]`. With a content
/// type the body is a form, else JSON; a `@raw` route gets it as it is.
/// Answers `[status, body]`.
pub(crate) fn request(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let state = call.instance();
        let routes = state.routes().await?;
        let target = args.text(1)?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let body = (!args.is_null(2)).then(|| args.bytes(2)).transpose()?;
        let sent = (!args.is_null(3)).then(|| args.bytes(3)).transpose()?;
        input::refuse_authorization(sent)?;
        let (route, values) = match routes.found(args.text(0)?, path) {
            Ok(found) => found,
            // Not a route of the app: a web path of a module, such as `/mcp`.
            Err(unknown) => {
                let kind = match args.is_null(5) {
                    false => args.text(5)?,
                    true => "application/json",
                };
                let asked = [
                    Val::Int(-1),
                    handle(&args, 4)?,
                    Val::Bytes(b"{}".to_vec()),
                    Val::Bool(true),
                    Val::from(kind),
                    Val::Bytes(body.unwrap_or_default().to_vec()),
                    Val::from(format!("{} {target}", args.text(0)?).as_str()),
                    Val::Bytes(sent.unwrap_or_default().to_vec()),
                ];
                return state.call.ask(Val::list(asked)).await.map_err(|_| unknown);
            }
        };
        let schema = input::Schema::read(&route.input, &route.places)?;
        if schema.raw() {
            let input = input::of_path(&schema, values, "", None, None)?;
            let kind = match args.is_null(5) {
                false => args.text(5)?,
                true if body.is_some() => "application/json",
                true => "",
            };
            let raw = [
                Val::Bool(true),
                Val::from(kind),
                Val::Bytes(body.unwrap_or_default().to_vec()),
                Val::from(target),
                Val::Bytes(sent.unwrap_or_default().to_vec()),
            ];
            let mut asked = vec![Val::Int(route.number), handle(&args, 4)?, Val::Bytes(input)];
            asked.extend(raw);
            return state.call.ask(Val::list(asked)).await;
        }
        // `cookie` and `origin` that the route does not declare go as headers.
        let added = schema.added(sent)?;
        if args.is_null(5) {
            let input = input::of_path(&schema, values, query, body, sent)?;
            let Some(added) = added else {
                return state.run(route.number, handle(&args, 4)?, input, true).await;
            };
            let asked = [Val::Int(route.number), handle(&args, 4)?, Val::Bytes(input), Val::Bool(true)];
            let mut asked = asked.to_vec();
            asked.extend([Val::Null, Val::Null, Val::from(target), Val::Bytes(added)]);
            return state.call.ask(Val::list(asked)).await;
        }
        let input = input::of_path(&schema, values, query, None, sent)?;
        let form = [Val::Bool(true), Val::from(args.text(5)?), Val::Bytes(body.unwrap_or_default().to_vec())];
        let mut asked = vec![Val::Int(route.number), handle(&args, 4)?, Val::Bytes(input)];
        asked.extend(form);
        if let Some(added) = added {
            asked.extend([Val::from(target), Val::Bytes(added)]);
        }
        state.call.ask(Val::list(asked)).await
    })
}

/// `testing.fuzz_routes/1`: `[status, body]` with the database files of this run
/// and every listed route.
pub(crate) fn fuzz_routes(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let files: Vec<String> = state.fuzzing()?.iter().map(|file| file.path.display().to_string()).collect();
        let routes = state.routes().await?;
        let routes: Vec<_> = routes
            .all()
            .iter()
            .map(|one| {
                json!({
                    "number": one.number, "name": one.name, "method": one.method, "path": one.path,
                    "stream": one.stream, "public": one.public, "allow": one.allow,
                    "input": fuzz_form::input_of(&one.input, &one.places), "output": one.output,
                })
            })
            .collect();
        let body = json!({ "files": files, "routes": routes }).to_string().into_bytes();
        Ok(Reply::Value(Val::list([Val::Int(200), Val::Bytes(body)])))
    })
}

/// `testing.fuzz_run/1`: `[number, input JSON, asker or NULL]`. Runs the route of
/// that number, so two handlers of one name stay apart. Answers `[status, body]`.
pub(crate) fn fuzz_run(call: Call<State>) -> Work {
    Box::pin(async move {
        let args = call.args()?;
        let state = call.instance();
        state.fuzzing()?;
        let (number, handle) = (args.int(0)?, handle(&args, 2)?);
        let mut input: serde_json::Value = serde_json::from_slice(args.bytes(1)?).unwrap_or_default();
        // A form goes as its own body, made from the values under `$form`.
        let given = input.as_object_mut().and_then(|input| input.remove(fuzz_form::FORM));
        let Some(serde_json::Value::Object(given)) = given else {
            return state.ask(number, handle, args.bytes(1)?.to_vec(), Val::from("fuzz")).await;
        };
        let routes = state.routes().await?;
        let route = routes.all().iter().find(|route| route.number == number);
        let places: serde_json::Value =
            serde_json::from_str(route.map_or("{}", |route| &route.places)).unwrap_or_default();
        let (kind, body) = fuzz_form::body(&given, &places[fuzz_form::FORM]);
        let asked = [
            Val::Int(number),
            handle,
            Val::Bytes(input.to_string().into_bytes()),
            Val::from("fuzz"),
            Val::from(kind.as_str()),
            Val::Bytes(body),
        ];
        state.call.ask(Val::list(asked)).await
    })
}
