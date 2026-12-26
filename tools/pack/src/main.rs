use std::path::PathBuf;
use std::process::ExitCode;

use v2_pack::args;
use v2_pack::pack::{self, Request};
use v2_pack::repo;

fn main() -> ExitCode {
    match run() {
        Ok(path) => {
            println!("{}", path.display());
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("v2-pack: {message}");
            ExitCode::from(1)
        }
    }
}

/// Reads the arguments, finds the repo from the current folder and packs the module.
fn run() -> Result<PathBuf, String> {
    let args = args::parse(std::env::args().skip(1))?;
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read the current folder: {e}"))?;
    let repo_root = repo::find_root(&cwd)?;
    let out_dir = args.out.unwrap_or_else(|| repo_root.join("dist"));
    pack::pack(&Request {
        repo_root,
        name: args.name,
        out_dir,
    })
}
