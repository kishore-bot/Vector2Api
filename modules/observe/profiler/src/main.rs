//! `vector2 profiler`: where the CPU time of one worker goes. Off until it is
//! run, always for a limited time, one run at a time. It opens no port, so only
//! a user of this computer starts it, and only for a process of their own. Its
//! files are readable by that user only; nothing goes into an answer of the app.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod args;
mod json;
mod private;
mod raw;
mod report;
mod sampler;
mod samples;
mod target;

#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{BufReader, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use args::Args;

fn profile(args: &Args) -> Result<(), String> {
    let app = std::env::current_dir().map_err(|error| format!("no current folder: {error}"))?;
    let pid = target::find(&app, args.pid)?;
    // Whatever the sampler makes is for this user only.
    #[cfg(unix)]
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let folder = private::folder(&app)?;
    let _one_at_a_time = private::lock(&folder)?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let sampler = sampler::choose()?;
    let kind = match sampler {
        sampler::Sampler::Own => "jsonl",
        sampler::Sampler::Spy(_) => "raw",
    };
    let raw = folder.join(format!("samples-{time}-{pid}.{kind}"));
    drop(private::create(&raw)?);
    eprintln!("sampling process {pid} for {} s ...", args.seconds);
    if let Err(why) = sampler::run(&sampler, pid, args.seconds, args.rate, &raw) {
        // A refused run leaves nothing behind.
        let _ = std::fs::remove_file(&raw);
        return Err(why);
    }
    let input = File::open(&raw).map_err(|error| format!("cannot read the samples: {error}"))?;
    let samples = match sampler {
        sampler::Sampler::Own => samples::read(BufReader::new(input))?,
        sampler::Sampler::Spy(_) => raw::read(BufReader::new(input))?,
    };
    let text = report::text(&samples, pid, args.seconds, args.rate, &app);
    let path = folder.join(format!("report-{time}-{pid}.txt"));
    private::create(&path)?
        .write_all(text.as_bytes())
        .map_err(|error| format!("cannot write the report: {error}"))?;
    private::prune(&folder, "samples-");
    private::prune(&folder, "report-");
    match args.json {
        true => println!("{}", json::line(&samples, &app)),
        false => println!("{text}\nWritten to {}", path.display()),
    }
    Ok(())
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args::parse(&words) {
        Ok(Some(args)) => profile(&args),
        Ok(None) => {
            print!("{}", args::HELP);
            Ok(())
        }
        Err(why) => Err(format!("{why}\n{}", args::HELP)),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::FAILURE
        }
    }
}
