//! The command of the app's process: the Python beside this program, in a
//! network and a process space of its own. There it has no way out, so no mail,
//! webhook, payment, HTTP call or job of another system is sent, whatever the
//! code of the app does.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::settings::{FUZZ, NET_NAMESPACE, OUTER_NET};

/// util-linux. A new user space needs no rights; `--kill-child` ends all that
/// the app started when the parent ends this one.
const CLOSE: [&str; 7] = ["--user", "--map-current-user", "--net", "--pid", "--fork", "--kill-child", "--"];

/// What is needed to start the app closed.
#[derive(Debug)]
pub struct Launcher {
    python: PathBuf,
    app: String,
    outer: PathBuf,
    /// Show what the app writes, for the run of one case.
    loud: bool,
}

impl Launcher {
    /// # Errors
    /// The network cannot be closed here, so nothing may be fuzzed.
    pub fn new(app: &str, loud: bool) -> Result<Self, String> {
        let refused = |why: String| {
            format!(
                "fuzz calls every route with made-up input, so it runs only where the network of the app can be \
                 closed: Linux with unshare. {why}"
            )
        };
        let outer = std::fs::read_link(NET_NAMESPACE).map_err(|error| refused(format!("{NET_NAMESPACE}: {error}")))?;
        let tried = Command::new("unshare").args(CLOSE).arg("true").stdin(Stdio::null()).output();
        match tried {
            Ok(done) if done.status.success() => {}
            Ok(done) => return Err(refused(String::from_utf8_lossy(&done.stderr).trim().to_owned())),
            Err(error) => return Err(refused(format!("unshare: {error}"))),
        }
        let program = std::env::current_exe().map_err(|error| refused(error.to_string()))?;
        let python = program.parent().map_or_else(|| PathBuf::from("python"), |bin| bin.join("python"));
        if !Path::new(&python).exists() {
            return Err(format!("{} is not there. Install the module testing into your .venv", python.display()));
        }
        Ok(Self { python, app: app.to_owned(), outer, loud })
    }

    #[must_use]
    pub fn command(&self, new: bool) -> Command {
        let mut command = Command::new("unshare");
        command.args(CLOSE).arg(&self.python).args(["-m", "vector2.testing._fuzz", &self.app]);
        command.env(v2_config::FLAVOR_VARIABLE, "dev");
        command.env(FUZZ, if new { "new" } else { "again" }).env(OUTER_NET, &self.outer);
        command.stderr(if self.loud { Stdio::inherit() } else { Stdio::null() });
        command
    }
}
