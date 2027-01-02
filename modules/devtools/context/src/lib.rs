//! `vector2 context`: the MCP server over standard input and output for coding
//! agents. It reads the files of the project and never runs them itself; only the
//! tools `advise` and `finish` start programs that import the app. The one thing
//! it writes on request is a decision, in `docs/decisions/`; it also notes which
//! tool was asked in `.vector/pulse/agents/` of the app.

// Printing does not panic when the reader is gone.
#[path = "../../../../engine/cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod advise;
mod asked;
mod cli;
mod decisions;
mod finish;
mod guide;
mod index;
mod program;
mod protocol;
mod search;
mod tools;

#[cfg(test)]
mod tests;

use std::io::{self, BufRead, Read, Write};
use std::process::ExitCode;

use v2_devtools_core::{git, state};

/// The longest message that is read.
const MOST_LINE: usize = 256 * 1024;

/// One line without its end, or None at the end of the input. A line over the
/// limit is skipped and comes back empty with `true`.
fn line(input: &mut impl BufRead) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut read = Vec::new();
    let most = MOST_LINE as u64 + 1;
    if input.by_ref().take(most).read_until(b'\n', &mut read)? == 0 {
        return Ok(None);
    }
    if read.len() <= MOST_LINE {
        read.truncate(read.trim_ascii_end().len());
        return Ok(Some((read, false)));
    }
    while read.last() != Some(&b'\n') {
        read.clear();
        if input.by_ref().take(most).read_until(b'\n', &mut read)? == 0 {
            break;
        }
    }
    Ok(Some((Vec::new(), true)))
}

fn serve() -> io::Result<()> {
    let from = std::env::current_dir()?;
    let root = git::root(&from)?;
    let found = asked::app_of(&from, &root);
    let asked = asked::Asked::new(found.as_deref());
    let app = found.unwrap_or_else(|| root.clone());
    let project = tools::Project { root, app, home: state::home()?, asked };
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some((message, too_long)) = line(&mut input)? {
        let answer = match too_long {
            true => Some(protocol::too_long()),
            false if message.is_empty() => None,
            false => protocol::answer(&project, &message),
        };
        if let Some(mut answer) = answer {
            answer.push(b'\n');
            output.write_all(&answer)?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Runs the Context MCP process until its input closes.
pub fn context_main() -> ExitCode {
    if std::env::args().len() > 1 {
        eprintln!("vector2 context takes no options: an agent starts it and talks MCP to it");
        return ExitCode::from(2);
    }
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        // Standard output belongs to the protocol.
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the local decision command.
pub use cli::decision_main;
