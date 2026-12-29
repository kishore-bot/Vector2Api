//! `vector2 api export`: the files for other tools. The arguments are
//! `[entry, folder, words, flavor]` and the answer is `[exit, text]`.

use std::path::{Path, PathBuf};

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::service::State;
use crate::{asyncapi, bruno, document, postman};

const USAGE: &str = "Use: vector2 api export [--openapi FILE] [--asyncapi FILE] [--postman FILE] [--bruno FOLDER]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    OpenApi,
    AsyncApi,
    Postman,
    Bruno,
}

/// The files that the words ask for.
pub(crate) fn wanted(words: &[String]) -> Result<Vec<(Kind, String)>, String> {
    let mut words = words.iter();
    if words.next().map(String::as_str) != Some("export") {
        return Err(USAGE.to_owned());
    }
    let mut wanted = Vec::new();
    while let Some(word) = words.next() {
        let (option, attached) = match word.split_once('=') {
            Some((option, value)) => (option, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let kind = match option {
            "--openapi" => Kind::OpenApi,
            "--asyncapi" => Kind::AsyncApi,
            "--postman" => Kind::Postman,
            "--bruno" => Kind::Bruno,
            _ => return Err(USAGE.to_owned()),
        };
        let value = attached.or_else(|| words.next().cloned());
        match value.filter(|value| !value.is_empty() && !value.starts_with("--")) {
            Some(value) => wanted.push((kind, value)),
            None => return Err(format!("{option} needs a path. {USAGE}")),
        }
    }
    if wanted.is_empty() {
        return Err(USAGE.to_owned());
    }
    Ok(wanted)
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot make {}: {error}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Writes into a folder that is new, empty or already a Bruno collection, so that
/// no other folder of the developer gets files. Nothing is removed.
fn folder(target: &Path, files: &[bruno::File]) -> Result<(), String> {
    let used = std::fs::read_dir(target).is_ok_and(|mut entries| entries.next().is_some());
    if used && !target.join("opencollection.yml").is_file() {
        return Err(format!("{} is not empty and is no Bruno collection. Name another folder.", target.display()));
    }
    files.iter().try_for_each(|(name, text)| write(&target.join(name), text))
}

async fn export(state: &State, app: &str, words: &[String]) -> Result<String, String> {
    let wanted = wanted(words)?;
    let routes = if wanted.iter().any(|(kind, _)| *kind != Kind::AsyncApi) {
        state.routes().await.map_err(|error| error.message().to_owned())?
    } else {
        Vec::new()
    };
    let events = if wanted.iter().any(|(kind, _)| *kind == Kind::AsyncApi) {
        state.events().await.map_err(|error| error.message().to_owned())?
    } else {
        Val::Null
    };
    let auth = state.auth().await.map_err(|error| error.message().to_owned())?;
    let mut said = String::new();
    for (kind, name) in wanted {
        let path = PathBuf::from(app).join(&name);
        match kind {
            Kind::AsyncApi => {
                let events = asyncapi::events(&events)?;
                let count = events.len();
                write(&path, &format!("{:#}\n", asyncapi::make(&state.config, events)))?;
                said.push_str(&format!("wrote {name} ({count} events)\n"));
                continue;
            }
            Kind::OpenApi => write(&path, &format!("{:#}\n", document::make(&state.config, &routes, &auth)))?,
            Kind::Postman => write(&path, &format!("{:#}\n", postman::make(&state.config, &routes)))?,
            Kind::Bruno => folder(&path, &bruno::make(&state.config, &routes))?,
        }
        said.push_str(&format!("wrote {name} ({} routes)\n", routes.len()));
    }
    Ok(said)
}

fn read(args: &Args<'_>) -> Result<(String, Vec<String>), Error> {
    let words = args.list(2)?;
    let words = (0..words.len()).map(|at| words.text(at).map(str::to_owned));
    Ok((args.text(1)?.to_owned(), words.collect::<Result<_, _>>()?))
}

/// `openapi.command/1`.
pub(crate) fn run(call: Call<State>) -> Work {
    Box::pin(async move {
        let (app, words) = read(&call.args()?)?;
        let (exit, text) = match export(call.instance(), &app, &words).await {
            Ok(text) => (0, text),
            Err(why) => (1, format!("{why}\n")),
        };
        Ok(Reply::Value(Val::list([Val::Int(exit), Val::from(text)])))
    })
}
