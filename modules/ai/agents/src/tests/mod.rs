//! A fake model and fake routes around the real loop and the memory book.

mod approvals;
mod declarations;
mod memory;
mod old;
mod results;
mod limits;
mod meaning;
mod shown;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use v2_sdk::{Error, Val};

use crate::book::mem::MemBook;
use crate::declare::Agent;
use crate::memo::Proposed;
use crate::memory::meaning::Embedder;
use crate::model::{Request, Said};
use crate::run::{Doors, Loop};
use crate::who::{Busy, Who};
use crate::settings::AgentsSettings;
use crate::tool::{Target, Tool};

#[derive(Default)]
pub(super) struct Fake {
    /// What the model says, in order.
    pub(super) says: RefCell<VecDeque<Said>>,
    /// The tools offered at each model call.
    pub(super) offered: RefCell<Vec<Val>>,
    /// The messages of each model call.
    pub(super) asked: RefCell<Vec<Val>>,
    /// The calls that reached a route.
    pub(super) ran: RefCell<Vec<(String, String)>>,
    pub(super) data: RefCell<String>,
    /// The model never answers.
    pub(super) hangs: Cell<bool>,
    /// Set: notes are recalled by meaning.
    pub(super) embedder: Option<Embedder>,
    /// The texts of each embedding call.
    pub(super) embedded: RefCell<Vec<Vec<String>>>,
    /// The embedding model is down.
    pub(super) down: Cell<bool>,
    /// Set: what runs do is recorded.
    pub(super) journal: Option<v2_agent_journal::Journal>,
}

/// One number for each word that the tests look for.
fn vector(text: &str) -> Vec<u8> {
    let found = |word: &str| if text.contains(word) { 1.0_f32 } else { 0.0 };
    [found("tea"), found("coffee"), found("bike"), 0.1].iter().flat_map(|value| value.to_le_bytes()).collect()
}

impl Doors for Fake {
    fn journal(&self) -> Option<&v2_agent_journal::Journal> {
        self.journal.as_ref()
    }

    fn embedder(&self) -> Option<&Embedder> {
        self.embedder.as_ref()
    }

    async fn embed(&self, _who: &Who, texts: &[&str]) -> Result<Vec<Vec<u8>>, Error> {
        if self.down.get() {
            return Err(Error::failed("fake", "the embedder is down"));
        }
        self.embedded.borrow_mut().push(texts.iter().map(|text| (*text).to_owned()).collect());
        Ok(texts.iter().map(|text| vector(text)).collect())
    }

    async fn chat(&self, _who: &Who, request: Request) -> Result<Said, Error> {
        self.asked.borrow_mut().push(request.messages);
        self.offered.borrow_mut().push(request.options);
        if self.hangs.get() {
            std::future::pending::<()>().await;
        }
        let said = self.says.borrow_mut().pop_front();
        said.ok_or_else(|| Error::failed("fake", "no more answers"))
    }

    async fn tool(&self, _who: &Who, tool: &Tool, arguments: &str) -> Result<(i64, String), Error> {
        self.ran.borrow_mut().push((tool.name.clone(), arguments.to_owned()));
        Ok((200, self.data.borrow().clone()))
    }
}

pub(super) fn answer(text: &str) -> Said {
    Said { text: text.to_owned(), calls: Vec::new(), input: 10, output: 5 }
}

pub(super) fn calls(wanted: &[(&str, &str)]) -> Said {
    let calls = wanted.iter().enumerate().map(|(at, (name, arguments))| Proposed {
        id: format!("c{at}"),
        name: (*name).to_owned(),
        arguments: (*arguments).to_owned(),
    });
    Said { text: String::new(), calls: calls.collect(), input: 10, output: 5 }
}

fn tool(name: &str, writes: bool, allow: Option<&str>) -> Tool {
    Tool {
        name: name.to_owned(),
        model_name: crate::tool::model_name(name),
        target: Target::Route(1),
        writes,
        ask: writes,
        allow: allow.map(str::to_owned),
        about: String::new(),
        schema: r#"{"type":"object"}"#.to_owned(),
    }
}

pub(super) fn agent() -> Agent {
    Agent {
        name: "Help.ask".to_owned(),
        instruct: "Help with orders.".to_owned(),
        profile: String::new(),
        tools: vec![tool("Orders.get", false, Some("orders.read")), tool("Orders.cancel", true, None)],
        max_rounds: 3,
        seconds: 30,
        max_tokens: 100_000,
        max_output: 100,
        memory: 0,
        by_meaning: false,
        input: None,
    }
}

pub(super) fn who(tenant: &str, user: &str, permissions: &[&str]) -> Who {
    Who {
        tenant: tenant.to_owned(),
        user: user.to_owned(),
        handle: 1,
        permissions: permissions.iter().map(|one| (*one).to_owned()).collect(),
        limited: false,
        cell: Val::Null,
    }
}

pub(super) fn ann() -> Who {
    who("acme", "ann", &["orders.read"])
}

#[derive(Default)]
pub(super) struct World {
    pub(super) book: MemBook,
    pub(super) fake: Fake,
    pub(super) settings: AgentsSettings,
    pub(super) busy: Busy,
}

impl World {
    pub(super) fn new(says: impl IntoIterator<Item = Said>) -> Self {
        let world = Self::default();
        world.fake.says.borrow_mut().extend(says);
        world
    }

    /// As with a database: a run may wait.
    pub(super) fn run(&self) -> Loop<'_, MemBook, Fake> {
        Loop { book: &self.book, doors: &self.fake, settings: &self.settings, busy: &self.busy, durable: true }
    }
}

/// Runs a test future on one thread with a clock, as the module does.
pub(super) fn block_on<T>(future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build();
    runtime.expect("a runtime").block_on(future)
}
