//! Reads the arguments of the services. Lists here are plain: the engine sends a
//! Python list, tuple or dataclass as one LIST of its items, with no tag.
//!
//! `ai.chat/1` `[asker, profile, messages, options]`; `messages` is a LIST of
//! `[role, text, cache]`; `options` is a LIST of `[name, value]`.

use v2_sdk::{Args, Error};

use crate::error::refused;
use crate::plan::{Answered, Call, Item, Plan, Role, Tool};

/// Who asks: the tenant and the user, from the engine. `None` is a job or a start hook.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Asker {
    pub(crate) tenant: String,
    pub(crate) user: String,
}

/// Reads the caller cell at `index`: NULL, or `[handle, tenant, user, permissions]`.
/// The handle and the permissions are the engine's; the gateway uses the tenant and user.
pub(crate) fn asker(args: &Args<'_>, index: usize) -> Result<Option<Asker>, Error> {
    if args.is_null(index) {
        return Ok(None);
    }
    let cell = args.list(index)?;
    if cell.len() < 3 {
        return Err(refused("E_VALIDATION", "the caller must be [handle, tenant, user, permissions]"));
    }
    let tenant = cell.text(1)?.to_owned();
    let user = cell.text(2)?.to_owned();
    if tenant.is_empty() || user.is_empty() {
        return Err(refused("E_FORBIDDEN", "the caller needs a tenant and a user"));
    }
    Ok(Some(Asker { tenant, user }))
}

/// `[asker, profile, messages, options]`, read in full.
pub(crate) struct ChatArgs {
    pub(crate) asker: Option<Asker>,
    pub(crate) profile: String,
    pub(crate) plan: Plan,
}

pub(crate) fn chat_args(args: &Args<'_>) -> Result<ChatArgs, Error> {
    if args.len() != 4 {
        return Err(refused("E_VALIDATION", "the call takes asker, profile, messages and options"));
    }
    let asker = asker(args, 0)?;
    let profile = args.text(1)?.to_owned();
    let mut plan = messages(&args.list(2)?)?;
    options(&args.list(3)?, &mut plan)?;
    plan.check()?;
    Ok(ChatArgs { asker, profile, plan })
}

fn messages(list: &Args<'_>) -> Result<Plan, Error> {
    let mut plan = Plan::default();
    for index in 0..list.len() {
        let item = list.list(index)?;
        if item.len() != 3 {
            return Err(refused("E_VALIDATION", "each message is [role, text, cache]"));
        }
        let role = Role::parse(item.text(0)?)
            .ok_or_else(|| refused("E_VALIDATION", "a message role must be system, user or assistant"))?;
        plan.items.push(Item::Text { role, text: item.text(1)?.to_owned(), cache: item.bool(2)? });
    }
    Ok(plan)
}

/// Each option is `[name, value]`. An unknown name is refused, so a typo is never ignored.
fn options(list: &Args<'_>, plan: &mut Plan) -> Result<(), Error> {
    for index in 0..list.len() {
        let option = list.list(index)?;
        if option.len() != 2 {
            return Err(refused("E_VALIDATION", "each option is [name, value]"));
        }
        let name = option.text(0)?;
        match name {
            "max_output" => {
                let value = option.int(1)?;
                plan.max_output = Some(u64::try_from(value).ok().filter(|value| *value >= 1).ok_or_else(|| {
                    refused("E_VALIDATION", "max_output must be at least 1")
                })?);
            }
            "temperature" => plan.temperature = Some(option.float(1)?),
            "schema" => plan.schema = Some(option.text(1)?.to_owned()),
            "tools" => plan.tools = tools(&option.list(1)?)?,
            "calls" => plan.items.push(Item::Calls(calls(&option.list(1)?)?)),
            "results" => plan.items.push(Item::Results(results(&option.list(1)?)?)),
            _ => return Err(refused("E_VALIDATION", format!("unknown option {name}"))),
        }
    }
    Ok(())
}

fn tools(list: &Args<'_>) -> Result<Vec<Tool>, Error> {
    (0..list.len())
        .map(|index| {
            let item = list.list(index)?;
            if item.len() != 3 {
                return Err(refused("E_VALIDATION", "each tool is [name, about, schema]"));
            }
            Ok(Tool { name: item.text(0)?.to_owned(), about: item.text(1)?.to_owned(), schema: item.text(2)?.to_owned() })
        })
        .collect()
}

fn calls(list: &Args<'_>) -> Result<Vec<Call>, Error> {
    (0..list.len())
        .map(|index| {
            let item = list.list(index)?;
            if item.len() != 3 {
                return Err(refused("E_VALIDATION", "each call is [id, name, arguments]"));
            }
            Ok(Call { id: item.text(0)?.to_owned(), name: item.text(1)?.to_owned(), arguments: item.text(2)?.to_owned() })
        })
        .collect()
}

fn results(list: &Args<'_>) -> Result<Vec<Answered>, Error> {
    (0..list.len())
        .map(|index| {
            let item = list.list(index)?;
            if item.len() != 3 {
                return Err(refused("E_VALIDATION", "each result is [id, name, text]"));
            }
            Ok(Answered { id: item.text(0)?.to_owned(), name: item.text(1)?.to_owned(), text: item.text(2)?.to_owned() })
        })
        .collect()
}

/// `[asker, stream, close]` for `ai.next/1`.
pub(crate) struct NextArgs {
    pub(crate) asker: Option<Asker>,
    pub(crate) stream: u64,
    pub(crate) close: bool,
}

pub(crate) fn next_args(args: &Args<'_>) -> Result<NextArgs, Error> {
    if args.len() != 3 {
        return Err(refused("E_VALIDATION", "the call takes asker, stream and close"));
    }
    let stream = u64::try_from(args.int(1)?).map_err(|_| refused("E_NOT_FOUND", "stream not found"))?;
    Ok(NextArgs { asker: asker(args, 0)?, stream, close: args.bool(2)? })
}

/// `[asker, profile, texts]` for `ai.embed/1`.
pub(crate) struct EmbedArgs {
    pub(crate) asker: Option<Asker>,
    pub(crate) profile: String,
    pub(crate) texts: Vec<String>,
}

pub(crate) fn embed_args(args: &Args<'_>) -> Result<EmbedArgs, Error> {
    if args.len() != 3 {
        return Err(refused("E_VALIDATION", "the call takes asker, profile and texts"));
    }
    let list = args.list(2)?;
    let texts = (0..list.len()).map(|index| list.text(index).map(str::to_owned)).collect::<Result<Vec<_>, _>>()?;
    if texts.is_empty() || texts.len() > 128 {
        return Err(refused("E_VALIDATION", "give from 1 to 128 texts to embed"));
    }
    Ok(EmbedArgs { asker: asker(args, 0)?, profile: args.text(1)?.to_owned(), texts })
}
