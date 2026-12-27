//! `vector2 graphql schema`: writes the SDL file of the app. The arguments are
//! `[entry, folder, words, flavor]` and the answer is `[exit, text]`.

use std::path::Path;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::schema;
use crate::sdl;
use crate::state::State;

const USAGE: &str = "Use: vector2 graphql schema";

async fn write(state: &State, app: &str, words: &[String]) -> Result<String, String> {
    if words != ["schema"] {
        return Err(USAGE.to_owned());
    }
    let routes = state.routes().await.map_err(|error| error.message().to_owned())?;
    let (schema, left_out) = schema::build(&routes)?;
    let name = &state.config.schema;
    let file = Path::new(app).join(name);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot make the folder of {name}: {error}"))?;
    }
    std::fs::write(&file, sdl::write(&schema)).map_err(|error| format!("cannot write {name}: {error}"))?;
    let mut said = format!("wrote {name} ({} route fields)\n", schema.operations.len());
    for route in left_out {
        said.push_str(&format!("not offered over GraphQL: {route} has a type that GraphQL cannot say\n"));
    }
    Ok(said)
}

fn read(args: &Args<'_>) -> Result<(String, Vec<String>), Error> {
    let words = args.list(2)?;
    let words = (0..words.len()).map(|at| words.text(at).map(str::to_owned));
    Ok((args.text(1)?.to_owned(), words.collect::<Result<_, _>>()?))
}

/// `graphql.command/1`.
pub(crate) fn run(call: Call<State>) -> Work {
    Box::pin(async move {
        let (app, words) = read(&call.args()?)?;
        let (exit, text) = match write(call.instance(), &app, &words).await {
            Ok(text) => (0, text),
            Err(why) => (1, format!("{why}\n")),
        };
        Ok(Reply::Value(Val::list([Val::Int(exit), Val::from(text)])))
    })
}
