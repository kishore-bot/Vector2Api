//! The question that only a person can answer: `APPROVE`, typed at a terminal.
//!
//! A program that makes itself a pseudo terminal can answer it too. The check
//! stops the ordinary shell of an agent, not a program that wants to cheat.

use std::io::{self, BufRead, IsTerminal, Read, Write};

/// Whether `line` approves. Without a terminal nothing does.
pub fn confirmed(terminal: bool, line: &str) -> bool {
    terminal && line.strip_suffix('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) == Some("APPROVE")
}

pub fn terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

/// Fails at once without a terminal, else asks and reads one line.
pub fn ask(question: &str) -> io::Result<()> {
    if !terminal() {
        return Err(io::Error::other("only a person can do this, in an interactive terminal"));
    }
    eprint!("{question}\nType APPROVE and press Enter: ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().lock().take(64).read_line(&mut line)?;
    match confirmed(true, &line) {
        true => Ok(()),
        false => Err(io::Error::other("not approved, nothing was changed")),
    }
}

/// A plain question for files that one can delete again: `y`, `yes`, or no.
pub fn agreed(question: &str) -> io::Result<bool> {
    if !terminal() {
        return Err(io::Error::other(format!("{question} There is no terminal to ask in. Say it with --yes")));
    }
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().lock().take(16).read_line(&mut line)?;
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}
