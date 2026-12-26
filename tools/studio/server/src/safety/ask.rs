//! What the developer is asked before it happens. The question is a dialog of
//! the editor, never a part of the Studio page.

use super::url;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Call,
    Serve,
}

/// The question, or None when the action may go on. An address that cannot be
/// read is an error: nothing is done with it.
pub fn question(action: Action, address: &str, flavor: &str) -> Result<Option<String>, String> {
    let release = flavor == "release";
    match action {
        Action::Serve => Ok(release.then(|| {
            "Run the app with the flavor release on this computer? It uses the release settings and data."
                .to_string()
        })),
        Action::Call => {
            let target = url::read(address)?;
            let text = match (target.local, release) {
                (true, false) => return Ok(None),
                (true, true) => "Send this call with the flavor release? It may change real data.".to_string(),
                (false, false) => format!("Send this call, and its token, to {}? It is not this computer.", target.host),
                (false, true) => format!(
                    "Send this call, and its token, to {} with the flavor release? It may change real data.",
                    target.host
                ),
            };
            Ok(Some(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, question};

    #[test]
    fn dangerous_actions_are_asked_first() {
        let local = "https://localhost:8443";
        assert_eq!(question(Action::Call, local, "dev"), Ok(None));
        assert!(
            question(Action::Call, local, "release")
                .expect("ok")
                .is_some()
        );
        let far = question(Action::Call, "https://shop.example", "dev").expect("ok");
        assert!(far.expect("asked").contains("shop.example"));
        assert!(
            question(Action::Serve, "", "release")
                .expect("ok")
                .is_some()
        );
        assert_eq!(question(Action::Serve, "", "uat"), Ok(None));
        assert!(question(Action::Call, "https://localhost@x.io", "dev").is_err());
    }
}
