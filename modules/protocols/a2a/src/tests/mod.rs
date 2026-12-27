//! Tests of the rules, without an engine: the app behind [`Doors`] is a fake that
//! keeps what it was asked.

mod catalogue;
mod ops;
mod remote;
mod wire;

use std::cell::RefCell;

use v2_sdk::Val;

use crate::catalogue::Catalogue;
use crate::ops::{Agents, Caller, Doors};
use crate::settings::Config;
use crate::wire::{Fault, NO_TASK};

/// The input of the route of an agent, and its answer.
const QUESTION: &str = r#"{"type":"object","properties":{"body":{"type":"object","properties":{"question":{"type":"string"}}}}}"#;
const NONE: &str = r#"{"type":"object","properties":{}}"#;

fn route(number: i64, name: &str, read: bool, stream: bool, allow: Option<&str>, agent: bool) -> Val {
    Val::list([
        Val::Int(number),
        Val::from(name),
        Val::from(if read { "GET" } else { "POST" }),
        Val::from("/x"),
        Val::Bool(read),
        Val::Bool(stream),
        Val::Bool(false),
        allow.map_or(Val::Null, Val::from),
        Val::from("Answers about orders."),
        Val::from(if agent { QUESTION } else { NONE }),
        match (stream, agent) {
            (true, _) => Val::Null,
            // As the engine says it: an `Agent` answer has no schema.
            (false, true) => Val::Null,
            (false, false) => Val::from(r#"{"type":"string"}"#),
        },
    ])
}

fn routes() -> Val {
    Val::list([
        route(0, "Help.ask", false, false, Some("help"), true),
        route(1, "Orders.get", true, false, None, false),
        route(2, "Orders.cancel", false, false, Some("write"), false),
        route(3, "Orders.watch", true, true, None, false),
        route(4, "Secret.ask", false, false, None, true),
    ])
}

fn text_list(names: &[&str]) -> Val {
    Val::list(names.iter().map(|name| Val::from(*name)))
}

/// The settings of an app that offers these.
fn config(agents: &[&str], reads: &[&str], writes: &[&str]) -> Result<Config, v2_sdk::Error> {
    let pair = |key: &str, value: Val| (key.to_owned(), value);
    Config::from_pairs(vec![
        pair("url", Val::from("https://shop.example/a2a")),
        pair("name", Val::from("Shop")),
        pair("description", Val::from("Orders.")),
        pair("agents", text_list(agents)),
        pair("routes", text_list(reads)),
        pair("writes", text_list(writes)),
    ])
}

fn catalogue() -> Catalogue {
    let config = config(&["Help.ask"], &["Orders.get"], &["Orders.cancel"]).expect("settings");
    Catalogue::new(&config, &routes()).expect("catalogue")
}

fn caller(tenant: &str, user: &str, permissions: &[&str]) -> Caller {
    Caller {
        handle: 7,
        tenant: tenant.to_owned(),
        user: user.to_owned(),
        permissions: permissions.iter().map(|one| (*one).to_owned()).collect(),
        limited: false,
        cell: Val::list([Val::Int(7), Val::from(tenant), Val::from(user), text_list(permissions), Val::Bool(false)]),
    }
}

/// `[id, agent, state, text, steps, usage, waiting]`.
fn run_cell(id: &str, agent: &str, state: &str) -> Val {
    Val::list([
        Val::from(id),
        Val::from(agent),
        Val::from(state),
        Val::from("the text"),
        Val::list([]),
        Val::list([]),
        Val::Null,
    ])
}

/// One run of tenant `acme` and user `ann`, as the module `agents` would keep it.
struct App {
    agent: &'static str,
    state: &'static str,
    calls: RefCell<Vec<(i64, i64, String)>>,
    asked: RefCell<Vec<(Agents, Val)>>,
    status: i64,
    body: &'static str,
    /// The state that `agents.resume/1` gives back.
    resumed: &'static str,
}

impl App {
    fn with(agent: &'static str, state: &'static str) -> Self {
        Self {
            agent,
            state,
            calls: RefCell::default(),
            asked: RefCell::default(),
            status: 200,
            resumed: match state {
                "approved" | "declined" => "done",
                other => other,
            },
            body: r#"{"run":"r1","agent":"Help.ask","state":"done","text":"the text"}"#,
        }
    }
}

impl Doors for App {
    async fn call(&self, route: i64, handle: i64, input: Vec<u8>) -> Result<(i64, Vec<u8>), Fault> {
        self.calls.borrow_mut().push((route, handle, String::from_utf8(input).expect("utf-8")));
        Ok((self.status, self.body.as_bytes().to_vec()))
    }

    async fn agents(&self, service: Agents, asker: Val, run: Option<&str>) -> Result<Val, Fault> {
        let Val::List(fields) = &asker else { panic!("no asker") };
        let mine = fields[1] == Val::from("acme") && fields[2] == Val::from("ann");
        // Like `agents`: with a permission, somebody else's waiting run is seen.
        let approver = fields[1] == Val::from("acme") && fields[3] != Val::list([]);
        self.asked.borrow_mut().push((service, asker.clone()));
        match service {
            Agents::Unfinished if mine => Ok(Val::list([
                run_cell("r2", self.agent, "running"),
                run_cell("r1", self.agent, self.state),
                run_cell("r0", "Secret.ask", "waiting"),
            ])),
            Agents::Unfinished => Ok(Val::list([])),
            _ if run != Some("r1") || !(mine || (service == Agents::Get && approver)) => Err(NO_TASK),
            Agents::Get => Ok(run_cell("r1", self.agent, self.state)),
            Agents::Stop => Ok(Val::Bool(true)),
            Agents::Resume => Ok(run_cell("r1", self.agent, self.resumed)),
        }
    }
}
