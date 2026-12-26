//! Loads the installed modules of Vector2API: finds them, checks them, opens them
//! in the order of their needs, and routes calls to their services.
//!
//! A module is loaded only from its installed folder, never from the project. Two
//! steps: `load` + `check` (opens nothing; `vector2 check` and the supervisor of
//! several workers use it), and [`Set::open`] in each worker. A library is never
//! unloaded.

mod answer;
mod call;
mod error;
mod handles;
mod host;
mod instance;
mod library;
mod log;
mod manifest;
mod manifest_commands;
mod order;
mod registry;
mod set;
mod settings;
mod slab;
mod waiter;

pub use answer::{CallError, Kind, failure, into_result};
pub use call::{Call, Cancel};
pub use error::LoadError;
pub use handles::{Holder, close as close_handle, holder as handle_holder, open as open_handle};
pub use library::{LIBRARY, Loaded, load};
pub use log::{Sink, set_sink, write as write_log};
pub use manifest::{FILE as MANIFEST_FILE, Manifest, read as read_manifest};
pub use manifest_commands::{CommandSpec, RESERVED as ENGINE_WORDS, check_clashes};
pub use registry::{KindEntry, Kinds};
pub use set::{CLOSE_LIMIT, Set, load_all};
pub use settings::{Section, Value};
