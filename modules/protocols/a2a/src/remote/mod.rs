//! Calling another agent (`a2a.send/1`): a fixed address of the settings, the
//! card read at the start of use, and an answer that is data.

pub(crate) mod settings;
pub(crate) mod wire;

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use v2_client::{Client, Options, Request};
use v2_sdk::{Args, Call, Error, Level, Reply, Val, Work};

use crate::state::State;
use settings::Server;
use wire::Interface;

const CARD_PATH: &str = "/.well-known/agent-card.json";
/// How long a card is used before it is read again.
const CARD_AGE: Duration = Duration::from_secs(300);
/// The longest text of one message.
const MOST_TEXT: usize = 16 * 1024;

pub(crate) struct Remote {
    pub(crate) server: Server,
    client: Client,
    card: Mutex<Option<(Instant, Arc<Interface>)>>,
    next: AtomicU64,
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
        Ok(Self { server, client, card: Mutex::new(None), next: AtomicU64::new(1) })
    }

    /// One request with the token and the version. No redirect is followed.
    async fn fetch(&self, request: Request, body: bool) -> Result<Vec<u8>, &'static str> {
        let wrong = |error: v2_client::Error| error.message();
        let mut request = request.header("a2a-version", crate::wire::VERSION).map_err(wrong)?;
        if body {
            request = request.header("content-type", "application/json").map_err(wrong)?;
        }
        if let Some(token) = &self.server.token {
            request = request.header("authorization", &format!("Bearer {token}")).map_err(wrong)?;
        }
        let mut response = self.client.send(request).await.map_err(wrong)?;
        if response.status() != 200 {
            return Err("the agent did not answer 200");
        }
        response.body().read_all(self.server.max_answer).await.map_err(wrong)
    }

    async fn interface(&self) -> Result<Arc<Interface>, &'static str> {
        let kept = self.card.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some((_, interface)) = kept.filter(|(at, _)| at.elapsed() < CARD_AGE) {
            return Ok(interface);
        }
        let url = format!("{}{CARD_PATH}", self.server.url);
        let card = self.fetch(Request::get(url), false).await?;
        let interface = Arc::new(wire::interface(&card, &self.server.url)?);
        *self.card.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), interface.clone()));
        Ok(interface)
    }

    /// `[state, text]`.
    async fn ask(&self, text: &str) -> Result<(&'static str, String), &'static str> {
        let interface = self.interface().await?;
        let id = format!("v2-{}-{}", std::process::id(), self.next.fetch_add(1, Relaxed));
        let body = wire::request(&id, text, interface.tenant.as_deref());
        let answer = self.fetch(Request::post(&interface.url).body(body), true).await?;
        wire::answer(&answer, &id)
    }
}

/// Whether the caller cell `[handle, tenant, user, permissions, limited]` may ask
/// this agent.
pub(crate) fn permitted(server: &Server, tenant: &str, permissions: &[&str]) -> bool {
    permissions.contains(&server.permission.as_str())
        && server.tenant.as_deref().is_none_or(|wanted| wanted == tenant)
}

/// The same words for an agent that is not there and one of somebody else.
fn forbidden() -> Error {
    Error::refused("E_FORBIDDEN", "This caller may not ask an agent of this name.")
}

/// The agent, the tenant, the user and the text of a call that may go on.
fn read(state: &State, args: &Args<'_>) -> Result<(Arc<Remote>, String, String, String), Error> {
    if args.len() != 3 || args.is_null(0) {
        return Err(forbidden());
    }
    let asker = args.list(0)?;
    let (tenant, user) = (asker.text(1)?, asker.text(2)?);
    let names = asker.list(3)?;
    let permissions = (0..names.len()).map(|at| names.text(at)).collect::<Result<Vec<_>, _>>()?;
    let name = args.text(1)?;
    let remote = state.remotes.iter().find(|remote| remote.server.name == name).ok_or_else(forbidden)?;
    if user.is_empty() || !permitted(&remote.server, tenant, &permissions) {
        return Err(forbidden());
    }
    let text = args.text(2)?;
    if text.trim().is_empty() || text.len() > MOST_TEXT {
        return Err(Error::refused("E_VALIDATION", "Send a text of 1 to 16384 bytes."));
    }
    Ok((remote.clone(), tenant.to_owned(), user.to_owned(), text.to_owned()))
}

/// `a2a.send/1`: `[asker, name, text]` -> `[state, text, quoted text]`.
pub(crate) fn send(call: Call<Arc<State>>) -> Work {
    let state = call.instance().clone();
    let asked = call.args().and_then(|args| read(&state, &args));
    Box::pin(async move {
        let (remote, tenant, user, text) = asked?;
        let place = state.running.asking(&tenant, &user, state.config.running);
        let _place = place.map_err(|busy| Error::refused("E_OVERLOAD", busy.message))?;
        let name = &remote.server.name;
        match remote.ask(&text).await {
            Ok((answered, text)) => {
                let quoted = wire::quoted(name, answered, &text);
                let cells = [Val::from(answered), Val::from(text), Val::from(quoted)];
                Ok(Reply::Value(Val::list(cells)))
            }
            Err(why) => {
                state.host.log(Level::Warn, &format!("a2a: the agent {name} failed: {why}"));
                Err(Error::failed("a2a_remote", "The other agent could not be asked. It may have done a part."))
            }
        }
    })
}
