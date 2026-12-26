//! What the developer asked for with `vector2 install|remove|list|info`.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Install {
        names: Vec<String>,
        from: Option<PathBuf>,
    },
    Remove {
        names: Vec<String>,
    },
    List,
    Info {
        name: String,
    },
}
