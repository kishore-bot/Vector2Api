//! What the methods do. The app is behind [`Doors`], so the rules are here and
//! can be checked without an engine.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use v2_sdk::Val;

use crate::catalogue::{Catalogue, Kind, Skill};
use crate::params::{Listing, Sent, Wanted};
use crate::task::{Run, RunState, plausible_id};
use crate::wire::{FORBIDDEN, Fault, INTERNAL, NO_TASK, NOT_CANCELABLE, params, unsupported};

/// The most bytes of the answer of a route that becomes a message.
const MOST_ANSWER: usize = 1 << 20;

/// The verified caller of the request.
#[derive(Clone, Debug)]
pub(crate) struct Caller {
    pub(crate) handle: i64,
    pub(crate) tenant: String,
    pub(crate) user: String,
    pub(crate) permissions: Vec<String>,
    pub(crate) limited: bool,
    /// The asker cell as the engine filled it.
    pub(crate) cell: Val,
}

impl Caller {
    pub(crate) fn may(&self, permission: Option<&str>) -> bool {
        permission.is_none_or(|name| self.permissions.iter().any(|one| one == name))
    }

    /// The caller without any permission. `agents` then shows and ends only the
    /// runs of this user, never those that the caller may approve.
    pub(crate) fn own(&self) -> Val {
        Val::list([
            Val::Int(self.handle),
            Val::from(self.tenant.as_str()),
            Val::from(self.user.as_str()),
            Val::list([]),
            Val::Bool(self.limited),
        ])
    }
}

/// A service of the module `agents`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agents {
    Get,
    Stop,
    Unfinished,
    Resume,
}

pub(crate) trait Doors {
    /// `engine.call/1`: the status and the body.
    async fn call(&self, route: i64, handle: i64, input: Vec<u8>) -> Result<(i64, Vec<u8>), Fault>;
    /// A service of `agents`. A run that is not there is [`NO_TASK`].
    async fn agents(&self, service: Agents, asker: Val, run: Option<&str>) -> Result<Val, Fault>;
}

pub(crate) enum Outcome {
    Task(Run),
    Message(Value),
}

impl Outcome {
    /// `SendMessageResponse`, and the one event of a stream.
    pub(crate) fn json(&self) -> Value {
        match self {
            Self::Task(run) => json!({"task": run.task(true)}),
            Self::Message(message) => json!({"message": message}),
        }
    }
}

/// The agent of a run, when it is named and the caller may use it.
fn offered<'c>(catalogue: &'c Catalogue, caller: &Caller, run: &Run) -> Option<&'c Skill> {
    let skill = catalogue.find(&run.agent).filter(|skill| skill.kind == Kind::Agent)?;
    caller.may(skill.allow.as_deref()).then_some(skill)
}

/// A task of this tenant and user. Everything else is one answer.
pub(crate) async fn owned<D: Doors>(doors: &D, catalogue: &Catalogue, caller: &Caller, id: &str) -> Result<Run, Fault> {
    if !plausible_id(id) {
        return Err(NO_TASK);
    }
    let cell = doors.agents(Agents::Get, caller.own(), Some(id)).await?;
    let run = Run::from_cell(&cell).ok_or(INTERNAL)?;
    offered(catalogue, caller, &run).map(|_| run).ok_or(NO_TASK)
}

fn takes(accepts: &[String], media: &str) -> Result<(), Fault> {
    if accepts.is_empty() || accepts.iter().any(|one| one.eq_ignore_ascii_case(media) || one == "*/*") {
        Ok(())
    } else {
        Err(crate::wire::BAD_MEDIA)
    }
}

/// The skill of a new message: the one it names, or the only agent for a text.
fn choose<'c>(catalogue: &'c Catalogue, skill: Option<&str>) -> Result<&'c Skill, Fault> {
    match skill {
        Some(name) => catalogue.find(name).ok_or(params("This agent has no such skill.")),
        None => {
            let mut agents = catalogue.agents();
            match (agents.next(), agents.next()) {
                (Some(only), None) => Ok(only),
                _ => Err(params("Name the skill in a data part: {\"operation\": \"NAME\"}.")),
            }
        }
    }
}

fn message_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_nanos());
    format!("a2a-{}-{time}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed))
}

async fn run_route<D: Doors>(doors: &D, caller: &Caller, skill: &Skill, input: Vec<u8>) -> Result<Vec<u8>, Fault> {
    if !caller.may(skill.allow.as_deref()) {
        return Err(FORBIDDEN);
    }
    // The engine checks the permission, the rate, the guards and the types again.
    let (status, body) = doors.call(skill.route, caller.handle, input).await?;
    if !(200..300).contains(&status) {
        return Err(Fault::of_status(status));
    }
    if body.len() > MOST_ANSWER {
        return Err(INTERNAL);
    }
    Ok(body)
}

async fn operation<D: Doors>(
    doors: &D,
    caller: &Caller,
    skill: &Skill,
    arguments: Map<String, Value>,
    context: Option<String>,
) -> Result<Outcome, Fault> {
    let input = Value::Object(arguments).to_string().into_bytes();
    let body = run_route(doors, caller, skill, input).await?;
    let data: Value = match body.is_empty() {
        true => Value::Null,
        false => serde_json::from_slice(&body).map_err(|_| INTERNAL)?,
    };
    let mut message = json!({
        "messageId": message_id(),
        "role": "ROLE_AGENT",
        "parts": [{"data": data, "mediaType": "application/json"}],
    });
    if let Some(context) = context {
        message["contextId"] = json!(context);
    }
    Ok(Outcome::Message(message))
}

/// A message for a task that is there. It never approves. `agents.resume/1` takes
/// a run on only when it was answered, its question ran out of time (then it is
/// asked again) or its worker is gone; else it gives the run back as it is.
async fn follow<D: Doors>(doors: &D, catalogue: &Catalogue, caller: &Caller, id: &str) -> Result<Outcome, Fault> {
    let run = owned(doors, catalogue, caller, id).await?;
    if run.state.ended() {
        return Err(unsupported("The task has ended and takes no message."));
    }
    let cell = doors.agents(Agents::Resume, caller.cell.clone(), Some(id)).await?;
    let run = Run::from_cell(&cell).ok_or(INTERNAL)?;
    match run.state {
        RunState::Running => Err(unsupported("The task is working and takes no message.")),
        _ => Ok(Outcome::Task(run)),
    }
}

pub(crate) async fn send<D: Doors>(
    doors: &D,
    catalogue: &Catalogue,
    caller: &Caller,
    sent: Sent,
) -> Result<Outcome, Fault> {
    let Sent { wanted, context, accepts } = sent;
    match wanted {
        Wanted::Task(id) => {
            if context.is_some_and(|context| context != id) {
                return Err(params("contextId is not the one of this task."));
            }
            takes(&accepts, "text/plain")?;
            follow(doors, catalogue, caller, &id).await
        }
        Wanted::New { skill, text, arguments } => {
            let skill = choose(catalogue, skill.as_deref())?;
            if skill.kind == Kind::Operation {
                takes(&accepts, "application/json")?;
                return operation(doors, caller, skill, arguments.unwrap_or_default(), context).await;
            }
            takes(&accepts, "text/plain")?;
            if context.is_some() {
                return Err(params("This server makes the contextId of a new task. Leave it out."));
            }
            if text.trim().is_empty() || arguments.is_some() {
                return Err(params("Ask an agent with a text part, and no arguments."));
            }
            // `body` is the parameter of the route that `@agent` makes.
            let input = json!({"body": {"question": text}}).to_string().into_bytes();
            let body = run_route(doors, caller, skill, input).await?;
            Run::from_answer(&body).map(Outcome::Task).ok_or(INTERNAL)
        }
    }
}

pub(crate) async fn cancel<D: Doors>(
    doors: &D,
    catalogue: &Catalogue,
    caller: &Caller,
    id: &str,
) -> Result<Value, Fault> {
    let mut run = owned(doors, catalogue, caller, id).await?;
    if run.state.ended() {
        return Err(NOT_CANCELABLE);
    }
    match doors.agents(Agents::Stop, caller.own(), Some(id)).await? {
        Val::Bool(true) => {
            run.state = RunState::Stopped;
            Ok(run.task(false))
        }
        _ => Err(NOT_CANCELABLE),
    }
}

/// The runs of this user that have not ended, the newest first. `agents` keeps no
/// list of the ended ones.
pub(crate) async fn list<D: Doors>(
    doors: &D,
    catalogue: &Catalogue,
    caller: &Caller,
    wanted: Listing,
) -> Result<Value, Fault> {
    let Val::List(cells) = doors.agents(Agents::Unfinished, caller.own(), None).await? else {
        return Err(INTERNAL);
    };
    let mut runs = Vec::new();
    for cell in &cells {
        let run = Run::from_cell(cell).ok_or(INTERNAL)?;
        let fits = (wanted.context_id.is_empty() || wanted.context_id == run.id)
            && wanted.status.as_deref().is_none_or(|status| {
                status == "TASK_STATE_UNSPECIFIED" || status == run.state.name()
            });
        if fits && offered(catalogue, caller, &run).is_some() {
            runs.push(run);
        }
    }
    let from = match wanted.page_token.as_str() {
        "" => 0,
        token => {
            let at = runs.iter().position(|run| run.id == token);
            at.ok_or(params("pageToken is not one of this list. Start again without it."))? + 1
        }
    };
    let size = wanted.page_size.map_or(50, |size| usize::try_from(size).unwrap_or(50));
    let page: Vec<&Run> = runs.iter().skip(from).take(size).collect();
    let next = match page.last() {
        Some(last) if from + page.len() < runs.len() => last.id.as_str(),
        _ => "",
    };
    let tasks: Vec<Value> = page.iter().map(|run| run.task(wanted.include_artifacts)).collect();
    Ok(json!({"tasks": tasks, "nextPageToken": next, "pageSize": size, "totalSize": runs.len()}))
}
