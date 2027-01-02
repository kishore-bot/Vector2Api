//! What the developer asked for with `vector2 install|update|remove|list|info`.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Install {
        names: Vec<String>,
        from: Option<PathBuf>,
    },
    Update {
        /// `None`: the newest one.
        version: Option<String>,
        from: Option<PathBuf>,
        /// The second half: the engine is the new one already.
        modules_only: bool,
    },
    Remove {
        names: Vec<String>,
    },
    List,
    Info {
        name: String,
    },
}
