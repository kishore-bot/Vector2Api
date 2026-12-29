//! `[answers]`: the folders that `File.at` reads, and the other websites that a
//! `Redirect` may send a client to.

use std::path::PathBuf;

use v2_core::{StartupError, refuse};

use crate::file::Config;
use crate::web::valid_origin;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnswerSettings {
    /// Name and folder, in the order of the names.
    pub folders: Vec<(String, PathBuf)>,
    /// Exact origins in lower case.
    pub redirects: Vec<String>,
}

impl Config {
    /// `[answers]`, checked. A folder is below the folder of the app unless it
    /// starts at the root.
    ///
    /// # Errors
    /// An unknown key, a folder that is not there, or an address that is not an origin.
    pub fn answers(&mut self) -> Result<AnswerSettings, StartupError> {
        let mut found = AnswerSettings::default();
        let Some(values) = self.values("answers") else { return Ok(found) };
        self.claim("answers");
        for (key, value) in values {
            match (key.as_str(), value) {
                ("folders", toml::Value::Table(folders)) => {
                    for (name, folder) in folders {
                        let Some(text) = folder.as_str().filter(|text| !text.is_empty()) else {
                            refuse!("vector.toml [answers] folders.{name} is the path of a folder");
                        };
                        let path = self.folder.join(text);
                        if !path.is_dir() {
                            refuse!(
                                "vector.toml [answers] folders.{name}: there is no folder {}. Make it, or \
                                 change the path.",
                                path.display()
                            );
                        }
                        found.folders.push((name, path));
                    }
                }
                ("redirects", toml::Value::Array(listed)) => {
                    for one in listed {
                        let Some(text) = one.as_str() else {
                            refuse!("vector.toml [answers] redirects is a list of origins");
                        };
                        let Ok(origin) = valid_origin(text) else {
                            refuse!(
                                "vector.toml [answers] redirects has '{text}'. Use exact origins such as \
                                 https://pay.example.com, with no path"
                            );
                        };
                        found.redirects.push(origin);
                    }
                }
                _ => refuse!(
                    "vector.toml [answers] has {key}, which is not a list `redirects` or a table `folders`"
                ),
            }
        }
        Ok(found)
    }
}
