//! `vector2 dev --debug`: the port where a debugger (VS Code, Visual Studio, any
//! that speaks debugpy) reaches the app. Whoever reaches it can run any code, so
//! it is on 127.0.0.1 only and in `dev` only.

use std::net::{Ipv4Addr, TcpListener};
use std::time::{Duration, Instant};

/// The port that debuggers try first.
pub const PORT: u16 = 5678;
/// The helper process of debugpy holds the port a little longer than the version
/// that it served.
const FREE_WITHIN: Duration = Duration::from_secs(5);

/// `--debug [PORT]` and `--debug-wait`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Debug {
    pub port: u16,
    /// Stop before the app is loaded, until a debugger is there.
    pub wait: bool,
}

impl Debug {
    /// The options as one of `dev`, or of its child. `None`: not theirs. `next` is
    /// the word after, which is the port only when it is a number: a target may
    /// follow. The second value: `next` was taken.
    pub fn read(
        found: &mut Option<Self>,
        name: &str,
        inline: Option<&str>,
        next: Option<&String>,
    ) -> Result<Option<bool>, String> {
        let had = found.unwrap_or(Self { port: PORT, wait: false });
        if name == "--debug-wait" {
            if inline.is_some() {
                return Err("--debug-wait takes no value. Write --debug-wait, and --debug PORT for the port".into());
            }
            *found = Some(Self { wait: true, ..had });
            return Ok(Some(false));
        }
        if name != "--debug" {
            return Ok(None);
        }
        let next = next.filter(|word| word.bytes().all(|byte| byte.is_ascii_digit()) && !word.is_empty());
        let port = match (inline, next) {
            (Some(text), _) => number(text)?,
            (None, Some(text)) => number(text)?,
            (None, None) => had.port,
        };
        *found = Some(Self { port, ..had });
        Ok(Some(inline.is_none() && next.is_some()))
    }

    /// The words that hand it to the child.
    pub fn words(self) -> Vec<String> {
        let mut words = vec![format!("--debug={}", self.port)];
        words.extend(self.wait.then(|| "--debug-wait".to_owned()));
        words
    }

    /// The same for the service number `at` of a split app: a port of its own.
    pub fn of_service(self, at: u16) -> Result<Self, String> {
        let port = self.port.checked_add(at).ok_or("--debug: the services need a port each; choose a smaller PORT")?;
        Ok(Self { port, ..self })
    }

    /// Waits until the port is free. An error says what to do.
    pub fn free(self) -> Result<(), String> {
        let until = Instant::now() + FREE_WITHIN;
        while let Err(error) = TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)) {
            if Instant::now() >= until {
                return Err(format!(
                    "the debugger needs port {}, which cannot be used ({error}). Choose another: vector2 dev --debug {}",
                    self.port,
                    self.port.checked_add(1).unwrap_or(PORT),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

fn number(text: &str) -> Result<u16, String> {
    text.parse()
        .ok()
        .filter(|port| *port > 0)
        .ok_or_else(|| format!("--debug needs a port from 1 to 65535, not {text:?}"))
}

/// The answer to `run --debug`.
pub const ONLY_DEV: &str = "--debug works in dev only: whoever reaches the port can run any code. Use: vector2 dev --debug";
/// The folder that holds the debugpy of an editor, for an app without its own.
pub const PATH_VARIABLE: &str = "VECTOR2_DEBUGPY";
pub const NEEDS_PACKAGE: &str = "--debug needs debugpy. Run: uv pip install debugpy";

#[cfg(test)]
mod tests {
    use super::{Debug, PORT};

    fn read(words: &[&str]) -> (Result<Option<bool>, String>, Option<Debug>) {
        let mut found = None;
        let (name, inline) = words[0].split_once('=').map_or((words[0], None), |(name, value)| (name, Some(value)));
        let next = words.get(1).map(|word| (*word).to_owned());
        (Debug::read(&mut found, name, inline, next.as_ref()), found)
    }

    #[test]
    fn the_port_is_a_number_and_a_target_stays() {
        let on = |port| Some(Debug { port, wait: false });
        assert_eq!(read(&["--debug"]), (Ok(Some(false)), on(PORT)));
        assert_eq!(read(&["--debug", "5700"]), (Ok(Some(true)), on(5700)));
        assert_eq!(read(&["--debug=5700", "9"]), (Ok(Some(false)), on(5700)));
        assert_eq!(read(&["--debug", "shop.py"]), (Ok(Some(false)), on(PORT)));
        assert_eq!(read(&["--port", "1"]), (Ok(None), None));
        for wrong in ["--debug=0", "--debug=70000", "--debug=", "--debug=x", "--debug-wait=1"] {
            assert!(read(&[wrong]).0.is_err(), "{wrong}");
        }
        assert!(read(&["--debug", "70000"]).0.is_err());
    }

    #[test]
    fn a_taken_port_is_told_with_another_one() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("bound");
        let debug = Debug { port: taken.local_addr().expect("address").port(), wait: false };
        let said = debug.free().expect_err("taken");
        assert!(said.contains(&debug.port.to_string()) && said.contains("vector2 dev --debug"), "{said}");
        drop(taken);
        assert_eq!(debug.free(), Ok(()));
    }

    #[test]
    fn each_service_has_a_port() {
        let debug = Debug { port: 65535, wait: true };
        assert!(debug.of_service(1).is_err());
        assert_eq!(debug.of_service(0), Ok(debug));
        assert_eq!(debug.words(), ["--debug=65535", "--debug-wait"]);
    }
}
