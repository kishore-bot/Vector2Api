//! The settings of the editor. They may come from the folder that is open, so
//! they are data: each one is checked where it is used.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub target: String,
    pub flavor: String,
    pub url: String,
    /// Names only. The tokens stay in the secret storage of the editor.
    pub identities: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target: "app.py".into(),
            flavor: "dev".into(),
            url: "https://localhost:8443".into(),
            identities: Vec::new(),
        }
    }
}
