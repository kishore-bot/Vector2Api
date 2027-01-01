//! The address that the key of the vault goes to. `vector.toml` is in Git, so a
//! `git pull` can change `base_url`: the address that was used is kept on this
//! computer, and another one is asked about before anything is sent to it.

use std::io::{BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::store::Store;

/// Set by the command when a person sits at a terminal. Without it nothing asks.
static TERMINAL: AtomicBool = AtomicBool::new(false);

pub(crate) fn from_command(json: bool) {
    let person = !json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    TERMINAL.store(person, Relaxed);
}

fn asked(words: &str) -> bool {
    if !TERMINAL.load(Relaxed) {
        return false;
    }
    let mut out = std::io::stderr().lock();
    let _ = write!(out, "{words} Send it there? [y/N] ");
    let _ = out.flush();
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    read.is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

/// An address as it may be printed: nothing in it moves the cursor or hides text.
fn shown(address: &str) -> String {
    address.chars().map(|one| if one.is_ascii_graphic() { one } else { '?' }).collect()
}

/// `Ok`: the key may go to `address`. An address that was not allowed on this
/// computer, also the first one of a flavor, is asked about once.
pub(crate) fn check(store: &Store, flavor: &str, address: &str) -> Result<(), String> {
    check_with(store, flavor, address, &mut asked)
}

fn check_with(store: &Store, flavor: &str, address: &str, ask: &mut dyn FnMut(&str) -> bool) -> Result<(), String> {
    let words = match store.address(flavor)? {
        Some(known) if known == address => return Ok(()),
        Some(known) => format!(
            "The address of the AI has changed from {} to {}. The key of this app would be sent to the new one.",
            shown(&known),
            shown(address)
        ),
        None => format!("The key of this app would be sent to {}, for the first time on this computer.", shown(address)),
    };
    if !ask(&words) {
        return Err(format!("{words} Nothing was sent. To allow it, run vector2 advise in a terminal"));
    }
    store.keep_address(flavor, address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_address_is_asked_about_once() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let mut asks = Vec::new();
        let mut check = |address: &str, yes: bool| {
            check_with(&store, "dev", address, &mut |words| {
                asks.push(words.to_owned());
                yes
            })
        };
        assert!(check("https://one.example/v1", false).is_err(), "the first one too");
        check("https://one.example/v1", true).unwrap();
        check("https://one.example/v1", false).unwrap();
        assert!(check("https://two.example/\u{1b}[2J", false).is_err());
        check("https://two.example/v1", true).unwrap();
        check("https://two.example/v1", false).unwrap();
        assert_eq!(asks.len(), 4, "{asks:?}");
        assert!(asks[0].contains("sent to https://one.example/v1, for the first time"), "{asks:?}");
        assert!(asks[2].contains("from https://one.example/v1 to https://two.example/?[2J"), "{asks:?}");
    }
}
