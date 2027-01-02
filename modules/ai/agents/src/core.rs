//! The instance of the module: its settings, its book, the agents and the other
//! modules, and the calls that go to them.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use tokio::sync::OnceCell;
use v2_db_use::{Store, Time};
use v2_sdk::{Ask, Error, Host, Level, Reply, Val};

use crate::book::db::DbBook;
use crate::book::mem::MemBook;
use crate::book::{Allowance, Book, Claim, tables};
use crate::declare::Agent;
use crate::errors::{invalid, odd};
use crate::memo::Run;
use crate::memory::meaning::Embedder;
use crate::model::{Request, Said, said};
use crate::run::Doors;
use crate::who::{Busy, Who};
use crate::settings::AgentsSettings;
use crate::tool::{Target, Tool};

/// The places in `uses` of module.toml.
const ROUTES: usize = 0;
const CALL: usize = 1;
const WORKS: usize = 2;
const CHAT: usize = 3;
const RAG: usize = 4;
const DB: usize = 5;
const SOURCES: usize = 9;
const ABOUT: usize = 10;
const MCP_ALLOWED: usize = 11;
const MCP_DESCRIBE: usize = 12;
const MCP_CALL: usize = 13;
const SANDBOX_RUN: usize = 14;
const SANDBOX_PERMISSION: usize = 15;
const EMBED: usize = 16;
const EMBEDDING: usize = 17;
const INPUT: usize = 18;

/// The database when the app has one, else the memory of this worker.
pub(crate) enum Books {
    Db(DbBook),
    Mem(MemBook),
}

macro_rules! each {
    ($books:expr, $book:ident => $call:expr) => {
        match $books {
            Books::Db($book) => $call,
            Books::Mem($book) => $call,
        }
    };
}

impl Book for Books {
    async fn create(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<String, Error> {
        each!(self, book => book.create(tenant, run, token, lease).await)
    }

    async fn get(&self, tenant: &str, id: &str) -> Result<Option<Run>, Error> {
        each!(self, book => book.get(tenant, id).await)
    }

    async fn save(&self, tenant: &str, run: &Run, token: &str, lease: i64) -> Result<bool, Error> {
        each!(self, book => book.save(tenant, run, token, lease).await)
    }

    async fn claim(&self, tenant: &str, run: &Run, claim: Claim, token: &str, lease: i64) -> Result<bool, Error> {
        each!(self, book => book.claim(tenant, run, claim, token, lease).await)
    }

    async fn decide(&self, tenant: &str, id: &str, digest: &str, yes: bool, seconds: i64) -> Result<bool, Error> {
        each!(self, book => book.decide(tenant, id, digest, yes, seconds).await)
    }

    async fn stop(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        each!(self, book => book.stop(tenant, id, user).await)
    }

    async fn waiting(&self, tenant: &str, user: Option<&str>) -> Result<Vec<Run>, Error> {
        each!(self, book => book.waiting(tenant, user).await)
    }

    async fn unfinished(&self, tenant: &str, user: &str) -> Result<Vec<Run>, Error> {
        each!(self, book => book.unfinished(tenant, user).await)
    }

    async fn remove(&self, tenant: &str, id: &str, user: &str) -> Result<bool, Error> {
        each!(self, book => book.remove(tenant, id, user).await)
    }

    async fn clean(&self, keep: i64, before_day: i64, most: i64) -> Result<i64, Error> {
        each!(self, book => book.clean(keep, before_day, most).await)
    }

    async fn reserve(&self, tenant: &str, day: i64, allow: &Allowance<'_>, tokens: i64) -> Result<bool, Error> {
        each!(self, book => book.reserve(tenant, day, allow, tokens).await)
    }

    async fn settle(&self, tenant: &str, day: i64, who: &str, change: i64) -> Result<(), Error> {
        each!(self, book => book.settle(tenant, day, who, change).await)
    }

    async fn release(&self, tenant: &str, day: i64, who: &str, tokens: i64) -> Result<(), Error> {
        each!(self, book => book.release(tenant, day, who, tokens).await)
    }

    fn forget(&self, tenant: &str, id: &str) {
        // The database keeps its rows.
        if let Self::Mem(book) = self {
            book.forget(tenant, id);
        }
    }
}

pub struct Core {
    pub(crate) settings: AgentsSettings,
    pub(crate) books: Books,
    pub(crate) busy: Busy,
    /// Made before the port is open.
    pub(crate) agents: OnceCell<HashMap<String, Arc<Agent>>>,
    pub(crate) routes: Ask,
    pub(crate) works: Ask,
    call: Ask,
    chat: Ask,
    pub(crate) rag: Option<Ask>,
    pub(crate) rag_sources: Option<Ask>,
    pub(crate) about: Ask,
    pub(crate) mcp_allowed: Option<Ask>,
    mcp_describe: Option<Ask>,
    mcp_call: Option<Ask>,
    sandbox: Option<Ask>,
    pub(crate) sandbox_permission: Option<Ask>,
    pub(crate) embed: Option<Ask>,
    pub(crate) embedding: Option<Ask>,
    pub(crate) input: Option<Ask>,
    /// Set at the start when an agent recalls by meaning; else no note is embedded.
    pub(crate) embedder: OnceCell<Embedder>,
    /// Set at the start when `[pulse]` records; None costs one look.
    pub(crate) journal: OnceCell<v2_agent_journal::Journal>,
    /// The clean-up was started.
    pub(crate) cleaning: OnceCell<()>,
    host: Host,
    next: AtomicU64,
}

impl Core {
    pub(crate) fn open(settings: AgentsSettings, host: &Host) -> Result<Self, Error> {
        let uses = host.uses();
        let database = [uses.maybe_ask(DB)?, uses.maybe_ask(DB + 1)?, uses.maybe_ask(DB + 2)?, uses.maybe_ask(DB + 3)?];
        let books = if database.iter().all(Option::is_some) {
            let entry = settings.database.as_str();
            let store = Store::open(uses, DB, entry, "agents", &tables::tables(), &tables::functions())?;
            Books::Db(DbBook { store })
        } else if settings.database.is_empty() {
            Books::Mem(MemBook::default())
        } else {
            return Err(invalid("[agents] names a database, but the app has no database module"));
        };
        Ok(Self {
            books,
            busy: Busy::default(),
            agents: OnceCell::new(),
            routes: uses.ask(ROUTES)?,
            works: uses.ask(WORKS)?,
            call: uses.ask(CALL)?,
            chat: uses.ask(CHAT)?,
            rag: uses.maybe_ask(RAG)?,
            rag_sources: uses.maybe_ask(SOURCES)?,
            about: uses.ask(ABOUT)?,
            mcp_allowed: uses.maybe_ask(MCP_ALLOWED)?,
            mcp_describe: uses.maybe_ask(MCP_DESCRIBE)?,
            mcp_call: uses.maybe_ask(MCP_CALL)?,
            sandbox: uses.maybe_ask(SANDBOX_RUN)?,
            sandbox_permission: uses.maybe_ask(SANDBOX_PERMISSION)?,
            embed: uses.maybe_ask(EMBED)?,
            embedding: uses.maybe_ask(EMBEDDING)?,
            input: uses.maybe_ask(INPUT)?,
            embedder: OnceCell::new(),
            journal: OnceCell::new(),
            cleaning: OnceCell::new(),
            host: *host,
            next: AtomicU64::new(0),
            settings,
        })
    }

    pub(crate) fn durable(&self) -> bool {
        matches!(self.books, Books::Db(_))
    }

    /// The mark of one worker on a run it holds. No other worker makes the same.
    pub(crate) fn token(&self) -> String {
        format!("{}-{}-{}", std::process::id(), Time::now().0, self.next.fetch_add(1, Relaxed))
    }

    /// Never given any text of a question, an argument or a result.
    pub(crate) fn warn(&self, message: &str) {
        self.host.log(Level::Warn, message);
    }
}

async fn value(ask: Ask, args: Val) -> Result<Val, Error> {
    match ask.ask(args).await? {
        Reply::Value(value) => Ok(value),
        _ => Ok(Val::Null),
    }
}

/// The tools of one server with what it says of them now: `[[name, about, schema,
/// writes]]`. A tool that is left out is not offered. One that its server says
/// changes something is only offered where the declaration waits for a yes.
fn described(tools: &[(&Tool, &str)], answer: &Val) -> Vec<Tool> {
    let Val::List(rows) = answer else { return Vec::new() };
    rows.iter()
        .filter_map(|row| {
            let Val::List(fields) = row else { return None };
            let [Val::Text(name), Val::Text(about), Val::Text(schema), Val::Bool(writes)] = fields.as_slice() else {
                return None;
            };
            let (tool, _) = tools.iter().find(|(_, wanted)| wanted == name)?;
            if *writes && !tool.writes {
                return None;
            }
            Some(Tool { about: about.clone(), schema: schema.clone(), ..(*tool).clone() })
        })
        .collect()
}

impl Doors for Core {
    fn journal(&self) -> Option<&v2_agent_journal::Journal> {
        self.journal.get()
    }

    fn embedder(&self) -> Option<&Embedder> {
        self.embedder.get()
    }

    async fn embed(&self, who: &Who, texts: &[&str]) -> Result<Vec<Vec<u8>>, Error> {
        let (Some(ask), Some(embedder)) = (self.embed, self.embedder.get()) else {
            return Err(odd("ai.embed/1"));
        };
        let texts = Val::list(texts.iter().map(|text| Val::from(*text)));
        let answer = value(ask, Val::list([who.cell.clone(), Val::from(embedder.profile.as_str()), texts])).await?;
        let Val::List(items) = answer else { return Err(odd("ai.embed/1")) };
        items
            .into_iter()
            .map(|item| match item {
                Val::Bytes(bytes) => Ok(bytes.to_vec()),
                _ => Err(odd("ai.embed/1")),
            })
            .collect()
    }

    fn warn(&self, message: &str) {
        Core::warn(self, message);
    }

    async fn chat(&self, who: &Who, request: Request) -> Result<Said, Error> {
        let args = Val::list([who.cell.clone(), Val::from(request.profile), request.messages, request.options]);
        let answer = value(self.chat, args).await.inspect_err(|error| {
            self.warn(&format!("agents: ai.chat/1 failed: {}", error.code()));
        })?;
        said(&answer)
    }

    async fn offered(&self, who: &Who, tools: Vec<&Tool>) -> Vec<Tool> {
        let (remote, mut offered): (Vec<&Tool>, Vec<&Tool>) =
            tools.into_iter().partition(|tool| matches!(tool.target, Target::Remote { .. }));
        let mut made: Vec<Tool> = offered.drain(..).cloned().collect();
        let Some(ask) = self.mcp_describe else { return made };
        let mut servers: Vec<&str> = Vec::new();
        for tool in &remote {
            if let Target::Remote { server, .. } = &tool.target
                && !servers.contains(&server.as_str())
            {
                servers.push(server);
            }
        }
        for server in servers {
            let of_server: Vec<(&Tool, &str)> = remote
                .iter()
                .filter_map(|one| match &one.target {
                    Target::Remote { server: of, tool } if of == server => Some((*one, tool.as_str())),
                    _ => None,
                })
                .collect();
            let names = Val::list(of_server.iter().map(|(_, name)| Val::from(*name)));
            let args = Val::list([who.cell.clone(), Val::from(server), names]);
            match value(ask, args).await {
                Ok(answer) => made.extend(described(&of_server, &answer)),
                Err(error) => self.warn(&format!("agents: mcp_client.describe/1 failed: {}", error.code())),
            }
        }
        made
    }

    async fn tool(&self, who: &Who, tool: &Tool, arguments: &str) -> Result<(i64, String), Error> {
        let answer = match &tool.target {
            // The engine asks for the permission, the tenant and the rate here, each time.
            Target::Route(number) => {
                let input = Val::from(arguments.as_bytes().to_vec());
                value(self.call, Val::list([Val::Int(*number), Val::Int(who.handle), input])).await?
            }
            Target::Remote { server, tool } => {
                let ask = self.mcp_call.ok_or_else(|| odd("mcp_client.call/1"))?;
                let args = [who.cell.clone(), Val::from(server.as_str()), Val::from(tool.as_str()), Val::from(arguments)];
                return match value(ask, Val::list(args)).await? {
                    Val::List(items) => match items.as_slice() {
                        [Val::Int(status), Val::Text(text)] => Ok((*status, text.clone())),
                        _ => Err(odd("mcp_client.call/1")),
                    },
                    _ => Err(odd("mcp_client.call/1")),
                };
            }
            Target::Python => {
                let ask = self.sandbox.ok_or_else(|| odd("sandbox.run/1"))?;
                return Ok(crate::python::run(ask, who.cell.clone(), arguments, |error| {
                    self.warn(&format!("agents: sandbox.run/1 failed: {}", error.code()));
                })
                .await);
            }
            // The loop stores a note itself (`memory::call`).
            Target::Remember => return Err(odd("memory:remember")),
            Target::Source(source) => {
                let rag = self.rag.ok_or_else(|| odd("rag.context/1"))?;
                let given: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
                let Some(question) = given.get("question").and_then(serde_json::Value::as_str) else {
                    return Ok((422, "Give a text `question`.".to_owned()));
                };
                let args = Val::list([
                    who.cell.clone(),
                    Val::from(question),
                    Val::Null,
                    Val::Float(0.2),
                    Val::Int(5),
                    Val::list([Val::from(source.as_str())]),
                    Val::Null,
                    Val::Null,
                ]);
                let found = value(rag, args).await?;
                return match found {
                    Val::List(items) => match items.into_iter().next() {
                        Some(Val::Text(text)) => Ok((200, text)),
                        _ => Err(odd("rag.context/1")),
                    },
                    _ => Err(odd("rag.context/1")),
                };
            }
        };
        match answer {
            Val::List(items) => match items.as_slice() {
                [Val::Int(status), Val::Bytes(body)] => Ok((*status, String::from_utf8_lossy(body).into_owned())),
                _ => Err(odd("engine.call/1")),
            },
            _ => Err(odd("engine.call/1")),
        }
    }
}
