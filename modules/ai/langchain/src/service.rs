//! The two services. The first argument is the caller cell of the engine,
//! `[handle, tenant, user, permissions, limited]`.

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::State;
use crate::tools::{Tool, named, refuse};

/// The most bytes of one answer of a tool that the model sees.
const MOST_ANSWER: usize = 64 * 1024;
const MOST_ARGUMENTS: usize = 64 * 1024;

pub(crate) struct Caller {
    pub(crate) handle: i64,
    pub(crate) permissions: Vec<String>,
}

impl Caller {
    pub(crate) fn may(&self, tool: &Tool) -> bool {
        tool.allow.as_ref().is_none_or(|name| self.permissions.contains(name))
    }
}

fn texts(args: &Args<'_>, at: usize) -> Result<Vec<String>, Error> {
    let list = args.list(at)?;
    (0..list.len()).map(|at| list.text(at).map(str::to_owned)).collect()
}

fn read(args: &Args<'_>) -> Result<(Caller, Vec<String>, Vec<String>), Error> {
    if args.is_null(0) {
        return Err(Error::refused("E_FORBIDDEN", "A tool of the app needs a signed-in caller."));
    }
    let asker = args.list(0)?;
    let caller = Caller { handle: asker.int(0)?, permissions: texts(&asker, 3)? };
    Ok((caller, texts(args, 1)?, texts(args, 2)?))
}

async fn tools(state: &State, reads: &[String], writes: &[String]) -> Result<Vec<Tool>, Error> {
    let routes = match state.routes.ask(Val::list([])).await? {
        Reply::Value(value) => value,
        _ => Val::Null,
    };
    named(&routes, reads, writes)
}

/// `langchain.tools/1`: `[asker, reads, writes]` -> `[[name, about, schema, writes]]`,
/// only those that the caller may use.
pub(crate) fn list(call: Call<State>) -> Work {
    Box::pin(async move {
        let (caller, reads, writes) = read(&call.args()?)?;
        let tools = tools(call.instance(), &reads, &writes).await?;
        let first_write = reads.len();
        let rows = tools.iter().enumerate().filter(|(_, tool)| caller.may(tool)).map(|(at, tool)| {
            Val::list([
                Val::from(tool.name.as_str()),
                Val::from(tool.about.as_str()),
                Val::from(tool.schema.as_str()),
                Val::Bool(at >= first_write),
            ])
        });
        Ok(Reply::Value(Val::list(rows)))
    })
}

/// The answer, cut at a character so that it stays text.
pub(crate) fn cut(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    text[..text.floor_char_boundary(MOST_ANSWER)].to_owned()
}

/// `langchain.call/1`: `[asker, reads, writes, name, arguments]` -> `[status, text]`.
pub(crate) fn call(call: Call<State>) -> Work {
    Box::pin(async move {
        let state = call.instance();
        let args = call.args()?;
        let (caller, reads, writes) = read(&args)?;
        let (name, arguments) = (args.text(3)?.to_owned(), args.text(4)?.as_bytes().to_vec());
        if arguments.len() > MOST_ARGUMENTS {
            return Err(refuse("the arguments of a tool are at most 64 KiB"));
        }
        let tools = tools(state, &reads, &writes).await?;
        let Some(tool) = tools.iter().find(|tool| tool.name == name && caller.may(tool)) else {
            return Err(Error::refused("E_FORBIDDEN", "The caller has no tool of this name."));
        };
        let args = Val::list([Val::Int(tool.number), Val::Int(caller.handle), Val::from(arguments)]);
        let answer = match state.call.ask(args).await? {
            Reply::Value(Val::List(items)) => match items.as_slice() {
                [Val::Int(status), Val::Bytes(body)] => Val::list([Val::Int(*status), Val::from(cut(body))]),
                _ => return Err(Error::failed("bad_answer", "engine.call/1 answered in an unknown form.")),
            },
            _ => return Err(Error::failed("bad_answer", "engine.call/1 answered in an unknown form.")),
        };
        Ok(Reply::Value(answer))
    })
}
