//! The two services of the door. Everything that decides is in the other files;
//! here the engine is asked for its routes and to run one.

use std::sync::Arc;

use tokio::sync::OnceCell;
use v2_jsonrpc::{INTERNAL_ERROR, Id};
use v2_sdk::{Ask, Call, Error, Host, Level, Reply, Val, Work};

use crate::catalogue::{Catalogue, rows};
use crate::http::{self, Auth, Request, Web};
use crate::outcome;
use crate::protocol::{Pending, Step, refuse, step};
use crate::settings::Config;

const ROUTES: usize = 0;
const CALL: usize = 1;

pub struct State {
    config: Config,
    auth: Auth,
    host: Host,
    routes: Ask,
    call: Ask,
    /// Made at the first request: the routes are not there at open. `Err` is a
    /// wrong setting, which stays wrong until the app starts again.
    catalogue: OnceCell<Result<Arc<Catalogue>, Broken>>,
}

/// The settings name routes that cannot be tools. The log says which.
#[derive(Clone, Copy)]
struct Broken;

impl State {
    pub(crate) fn new(config: Config, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        Ok(Self {
            auth: Auth::new(&config),
            config,
            host: *host,
            routes: uses.ask(ROUTES)?,
            call: uses.ask(CALL)?,
            catalogue: OnceCell::new(),
        })
    }

    async fn catalogue(&self) -> Option<Arc<Catalogue>> {
        let made = self.catalogue.get_or_try_init(|| self.make()).await;
        made.ok()?.as_ref().ok().cloned()
    }

    /// `Err` is not kept: the next request asks again.
    async fn make(&self) -> Result<Result<Arc<Catalogue>, Broken>, ()> {
        let answer = match self.routes.ask(Val::list([])).await {
            Ok(Reply::Value(answer)) => answer,
            Ok(_) => Val::Null,
            Err(error) => {
                self.log(&format!("mcp: engine.routes/1 failed: {}", error.code()));
                return Err(());
            }
        };
        let Some(routes) = rows(&answer) else {
            self.log("mcp: engine.routes/1 answered in an unknown form. Update vector2api.");
            return Err(());
        };
        if routes.is_empty() {
            self.log("mcp: the app has no routes yet, so there is no tool to offer.");
            return Err(());
        }
        Ok(match Catalogue::new(&self.config, &routes) {
            Ok(catalogue) => Ok(Arc::new(catalogue)),
            Err(why) => {
                self.log(&why);
                Err(Broken)
            }
        })
    }

    fn log(&self, message: &str) {
        self.host.log(Level::Error, message);
    }

    /// Runs the route of a tool call for the caller of this request.
    async fn run(&self, mut pending: Pending) -> Web {
        let input = std::mem::take(&mut pending.input);
        let args = Val::list([Val::from(pending.number), Val::from(pending.handle), Val::from(input)]);
        let answer = self.call.ask(args).await;
        let id = Id::kept(&pending.id);
        match answer {
            Ok(Reply::Value(Val::List(items))) => match items.as_slice() {
                [Val::Int(status), Val::Bytes(body)] => {
                    outcome::of(&pending, *status, body, self.config.max_answer)
                }
                _ => self.broken(id, &pending.tool, "form"),
            },
            Ok(_) => self.broken(id, &pending.tool, "form"),
            Err(error) if error.code() == "E_FORBIDDEN" => {
                outcome::failed(pending.era, id, "This request has ended or may not call the tool.")
            }
            Err(error) => self.broken(id, &pending.tool, error.code()),
        }
    }

    /// A call that did not reach the route. The log names the tool and the code,
    /// never an argument.
    fn broken(&self, id: Id<'_>, tool: &str, code: &str) -> Web {
        self.log(&format!("mcp: the tool {tool} could not be run: {code}"));
        refuse(200, Some(id), INTERNAL_ERROR, "The tool could not be run.")
    }
}

/// `mcp.http/1`: one POST to the endpoint.
pub(crate) fn http(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let request = Request::read(call.args()?)?;
        let caller = match http::check(&state.config, &state.auth, &request) {
            Ok(caller) => caller,
            Err(web) => return Ok(web.into_reply()),
        };
        let Some(catalogue) = state.catalogue().await else {
            let message = "MCP is not set up. The server log says why.";
            return Ok(refuse(500, None, INTERNAL_ERROR, message).into_reply());
        };
        let web = match step(&catalogue, &request, caller) {
            Step::Reply(web) => web,
            Step::Call(pending) => state.run(pending).await,
        };
        Ok(web.into_reply())
    })
}

/// `mcp.metadata/1`: the protected resource metadata.
pub(crate) fn metadata(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let request = Request::read(call.args()?)?;
        if !http::origin_allowed(&state.config, &request) {
            return Ok(Web::empty(403).into_reply());
        }
        if !state.auth.metadata {
            return Ok(Web::empty(404).into_reply());
        }
        // Without the tools the rest is still true: a client can sign in.
        let catalogue = state.catalogue().await;
        let scopes = catalogue.as_ref().map(|all| all.scopes()).unwrap_or_default();
        Ok(Web::Json(http::metadata(&state.config, &scopes)).into_reply())
    })
}
