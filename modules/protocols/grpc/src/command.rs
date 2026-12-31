//! `vector2 grpc proto`: writes the .proto file of the app, keeping the numbers
//! of the file that is there. The arguments are `[entry, folder, words, flavor]`
//! and the answer is `[exit, text]`.

use std::path::Path;

use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::model;
use crate::numbers::{self, Proto};
use crate::state::State;

const USAGE: &str = "Use: vector2 grpc proto";

async fn write(state: &State, app: &str, words: &[String]) -> Result<String, String> {
    if words != ["proto"] {
        return Err(USAGE.to_owned());
    }
    let routes = state.routes(true).await.map_err(|error| error.message().to_owned())?;
    let (api, left_out) = model::build(&routes)?;
    let name = &state.config.proto;
    let file = Path::new(app).join(name);
    let old = match std::fs::read_to_string(&file) {
        Ok(text) => numbers::parse(&text)
            .map_err(|why| format!("{name}: {why}. Take the last committed file back and run again"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Proto::default(),
        Err(error) => return Err(format!("cannot read {name}: {error}")),
    };
    let new = numbers::merge(&api, &state.config.package, &old);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot make the folder of {name}: {error}"))?;
    }
    std::fs::write(&file, numbers::render(&new)).map_err(|error| format!("cannot write {name}: {error}"))?;
    let mut said = format!("wrote {name} ({} methods). Commit it.\n", api.methods.len());
    for route in left_out {
        said.push_str(&format!("not offered over gRPC: {route} has no gRPC name\n"));
    }
    Ok(said)
}

fn read(args: &Args<'_>) -> Result<(String, Vec<String>), Error> {
    let words = args.list(2)?;
    let words = (0..words.len()).map(|at| words.text(at).map(str::to_owned));
    Ok((args.text(1)?.to_owned(), words.collect::<Result<_, _>>()?))
}

/// `grpc.command/1`.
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
