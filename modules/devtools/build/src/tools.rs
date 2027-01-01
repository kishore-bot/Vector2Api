//! Starts other programs: uv and Python, with fixed words and never through a shell.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

/// The settings of uv that only say where files come from. Every other `UV_` variable
/// is taken away: some switch the check of hashes off.
const UV_KEPT: [&str; 15] = [
    "UV_CACHE_DIR", "UV_PYTHON_CACHE_DIR", "UV_DEFAULT_INDEX", "UV_INDEX", "UV_INDEX_URL", "UV_EXTRA_INDEX_URL", "UV_OFFLINE", "UV_HTTP_TIMEOUT",
    "UV_PYTHON_INSTALL_MIRROR", "UV_KEYRING_PROVIDER", "UV_NATIVE_TLS", "UV_SYSTEM_CERTS", "UV_CREDENTIALS_DIR", "UV_LOCK_TIMEOUT", "UV_CONCURRENT_DOWNLOADS",
];

fn uv_variable_stays(name: &str) -> bool {
    !name.starts_with("UV_") || UV_KEPT.contains(&name) || name.starts_with("UV_INDEX_")
}

/// uv, without the settings of the computer and the project.
pub fn uv(words: &[&str]) -> Command {
    let mut command = Command::new("uv");
    for (name, _) in std::env::vars_os().filter(|(name, _)| !name.to_str().is_some_and(uv_variable_stays)) {
        command.env_remove(name);
    }
    for name in ["VIRTUAL_ENV", "CONDA_PREFIX", "PYTHONPATH", "PYTHONHOME"] {
        command.env_remove(name);
    }
    command.args(["--no-config", "--no-progress", "--color", "never"]).args(words);
    command
}

/// Python `program` as a server has it: no variable of this computer changes what it
/// imports, and no other program is found.
pub fn python(program: &Path) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("PYTHON") || text.starts_with("VECTOR_") || ["VIRTUAL_ENV", "CONDA_PREFIX", "LD_LIBRARY_PATH", "LD_PRELOAD"].contains(&&*text) {
            command.env_remove(&name);
        }
    }
    command.env("PATH", "");
    command
}

/// Runs it to its end and gives what it printed.
///
/// # Errors
/// It is not there or it failed: the last lines of what it said.
pub fn output(command: &mut Command) -> Result<String, String> {
    let name = Path::new(command.get_program()).file_name().unwrap_or(OsStr::new("it")).to_string_lossy().into_owned();
    let done = command.output().map_err(|error| match error.kind() {
        ErrorKind::NotFound if name == "uv" => "vector2 build needs uv, which is not in PATH. Install it: https://docs.astral.sh/uv/".to_owned(),
        _ => format!("cannot start {name}: {error}"),
    })?;
    let said = String::from_utf8_lossy(&done.stdout).into_owned();
    if done.status.success() {
        return Ok(said);
    }
    Err(some_lines(&format!("{said}\n{}", String::from_utf8_lossy(&done.stderr)), 16))
}

/// The lines of a text, without the middle of a long one: the first lines say what
/// happened, the last ones why.
pub fn some_lines(text: &str, most: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    if lines.len() <= most {
        return lines.join("\n");
    }
    let first = most / 3;
    format!("{}\n...\n{}", lines[..first].join("\n"), lines[lines.len() - (most - first)..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_that_weakens_uv_does_not_reach_it() {
        for name in ["UV_NO_VERIFY_HASHES", "UV_INSECURE_HOST", "UV_TARGET", "UV_FIND_LINKS", "UV_PYTHON_DOWNLOADS_JSON_URL"] {
            assert!(!uv_variable_stays(name), "{name}");
        }
        for name in ["UV_DEFAULT_INDEX", "UV_INDEX_OURS_PASSWORD", "HOME"] {
            assert!(uv_variable_stays(name), "{name}");
        }
    }

    #[test]
    fn the_middle_of_a_long_text_is_left_out() {
        assert_eq!(some_lines("a\n\nb\nc\n", 3), "a\nb\nc");
        assert_eq!(some_lines("a\nb\nc\nd\ne", 3), "a\n...\nd\ne");
    }
}
