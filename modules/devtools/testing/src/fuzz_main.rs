//! `vector2 test --fuzz`. With `--fixture` it only writes the cases of a local
//! JSON Schema; without, it calls every route of the app (`runner`).

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;
use v2_testing::fuzz;
use v2_testing::runner::{self, launch::Launcher};

const MAX_SCHEMA: u64 = 64 * 1024;
const USAGE: &str = "vector2 test --fuzz --fixture NAME.json [--seed NUMBER] [--case 0..9]";

fn main() -> ExitCode {
    let args: Result<Vec<_>, _> = std::env::args_os().skip(1).map(|arg| arg.into_string()).collect();
    let Ok(args) = args else {
        eprintln!("error: arguments must be UTF-8");
        return ExitCode::from(2);
    };
    if matches!(args.as_slice(), [flag] if flag == "--help" || flag == "-h") {
        println!("{}\n{USAGE}", runner_usage());
        return ExitCode::SUCCESS;
    }
    if !args.iter().any(|arg| arg == "--fixture") {
        return match app(&args) {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::from(2)
            }
        };
    }
    match run(&args, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn runner_usage() -> String {
    "vector2 test --fuzz [--app app.py[:name]] [--seconds 60] [--cases 100] [--seed 0] [--route 'GET /path'] \
     [--case NUMBER]".to_owned()
}

/// Calls the routes of the app. The exit code: 0, 1 with findings, 2 when
/// nothing was called.
fn app(args: &[String]) -> Result<u8, String> {
    let options = runner::parse(args)?;
    if std::env::var_os(v2_config::FLAVOR_VARIABLE).is_some_and(|flavor| flavor != "dev") {
        return Err("fuzz runs only in the flavor dev".to_owned());
    }
    let launcher = Launcher::new(&options.app, options.case.is_some())?;
    let report = runner::run(&options, runner::Limits::default(), &|new| launcher.command(new))?;
    print!("{}", report.written(&options));
    Ok(report.exit())
}

fn run(args: &[String], output: &mut impl Write) -> Result<(), &'static str> {
    if std::env::var_os(v2_config::FLAVOR_VARIABLE).is_some_and(|flavor| flavor != "dev") {
        return Err("fuzz fixtures are available only in the dev flavor");
    }
    let Some((first, tail)) = args.split_first() else { return Err(USAGE) };
    if first != "--fuzz" {
        return Err(USAGE);
    }
    let (options, remainder) = tail.as_chunks::<2>();
    if !remainder.is_empty() || options.len() > 3 {
        return Err(USAGE);
    }
    let mut fixture = None;
    let mut seed = None;
    let mut case = None;
    for [option, value] in options {
        match option.as_str() {
            "--fixture" if fixture.is_none() => fixture = Some(value.as_str()),
            "--seed" if seed.is_none() => seed = Some(value.parse().map_err(|_| "use a nonnegative 64-bit seed")?),
            "--case" if case.is_none() => case = Some(value.parse().map_err(|_| "use a case number from 0 to 9")?),
            _ => return Err(USAGE),
        }
    }
    let name = fixture.ok_or(USAGE)?;
    let file = fixture_file(name)?;
    let mut bytes = Vec::new();
    file.take(MAX_SCHEMA + 1).read_to_end(&mut bytes).map_err(|_| "the fixture could not be read")?;
    if bytes.len() as u64 > MAX_SCHEMA {
        return Err("the fixture schema is larger than 64 KiB");
    }
    let schema: Value = serde_json::from_slice(&bytes).map_err(|_| "write the fixture as JSON Schema")?;
    let seed = seed.unwrap_or(0);
    for case in fuzz::cases(&schema, seed, case)? {
        let replay = format!("vector2 test --fuzz --fixture {name} --seed {seed} --case {}", case.number);
        let input: Value = serde_json::from_slice(&case.input).map_err(|_| "the fixture case is not JSON")?;
        let line = serde_json::json!({"number":case.number,"kind":case.kind,"input":input,"replay":replay});
        writeln!(output, "{line}").map_err(|_| "the fixture output could not be written")?;
    }
    Ok(())
}

fn fixture_file(name: &str) -> Result<File, &'static str> {
    if name.len() > 100 || !name.ends_with(".json")
        || !name.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err("use a fixture JSON filename in the current folder");
    }
    let path = Path::new(name);
    let info = fs::symlink_metadata(path).map_err(|_| "the fixture does not exist")?;
    if !info.is_file() || info.len() > MAX_SCHEMA {
        return Err("use a regular fixture file up to 64 KiB");
    }
    File::open(path).map_err(|_| "the fixture could not be opened")
}
