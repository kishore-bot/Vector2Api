//! Starts the MCP server once, as an agent would, to see that it answers.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const MOST: Duration = Duration::from_secs(10);

const TALK: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"vector2 connect","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
"#;

/// The program of the module `context`, which a wheel puts beside this one.
pub(super) fn beside() -> io::Result<PathBuf> {
    let path = std::env::current_exe()?.with_file_name(format!("v2-context{}", std::env::consts::EXE_SUFFIX));
    match path.is_file() {
        true => Ok(path),
        false => Err(io::Error::other("vector2 connect needs the module context too. Run: vector2 install context")),
    }
}

/// How many tools it has.
pub(super) fn tools(program: &Path, root: &Path) -> io::Result<usize> {
    let silent = || io::Error::other("the MCP server does not answer. Try it: vector2 context");
    let mut child = Command::new(program)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut input) = child.stdin.take() {
        // Dropped after it: the end of the input ends the server.
        input.write_all(TALK.as_bytes())?;
    }
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.map(|out| out.take(1 << 20).read_to_string(&mut text));
        text
    });
    let end = Instant::now() + MOST;
    while child.try_wait()?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(silent());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let text = reader.join().map_err(|_| silent())?;
    let answers = text.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let listed = answers.filter_map(|one| one["result"]["tools"].as_array().map(Vec::len)).next();
    listed.filter(|tools| *tools > 0).ok_or_else(silent)
}

pub(super) fn uv() -> bool {
    let asked = Command::new("uv").arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    asked.is_ok_and(|status| status.success())
}
