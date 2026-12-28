//! Loads the installed modules of Vector2API: finds them, checks them, opens them
//! in the order of their needs, and routes calls to their services.
//!
//! A module is loaded only from its installed folder, never from the project. Two
//! steps: `load` + `check` (opens nothing; `vector2 check` and the supervisor of
//! several workers use it), and [`Set::open`] in each worker. A library is never
//! unloaded.
//!
//! A service that gives many items is read as a flow: [`Set::open_flow`], or
//! [`Set::flow_in`] for one inside the answer of a call.

// Printing does not panic when the reader is gone.
#[path = "../../cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod answer;
mod call;
mod doors;
mod error;
mod flows;
mod handles;
mod host;
mod instance;
mod library;
mod log;
mod manifest;
mod manifest_auth;
mod manifest_door;
mod manifest_provides;
mod manifest_routes;
mod manifest_sessions;
mod manifest_commands;
mod manifest_programs;
mod order;
mod owned;
mod registry;
mod route;
mod set;
mod settings;
mod slab;
mod stop;
mod test;
mod uses;
mod waiter;

pub use answer::{CallError, Kind, failure, into_result};
pub use call::{Call, Cancel};
pub use doors::{BASE as ENGINE_BASE, Completer, DoorFlow, Doors, FlowDone, SERVICES as ENGINE_SERVICES, Switch};
pub use owned::{Owned, cell_answer};
pub use error::LoadError;
pub use flows::{Block, FlowReader, holds_flow};
pub use uses::UseSpec;
pub use handles::{Holder, attach as attach_handle, close as close_handle, holder as handle_holder, open as open_handle};
pub use library::{LIBRARY, Loaded, load};
pub use log::{Sink, set_sink, write as write_log};
pub use manifest::{FILE as MANIFEST_FILE, Manifest, read as read_manifest};
pub use manifest_auth::AuthSpec;
pub use manifest_door::DoorSpec;
pub use manifest_provides::Provides;
pub use manifest_routes::{DEFAULT_MAX_BODY, RouteLimit, WebRoute, made as made_routes};
pub use manifest_sessions::SessionSpec;
pub use slab::Slab as Numbers;
pub use manifest_commands::{CommandSpec, RESERVED as ENGINE_WORDS, check_clashes};
pub use registry::{KindEntry, Kinds};
pub use set::{CLOSE_LIMIT, Set, load_all};
pub use settings::{Section, Value};
pub use stop::{STOP_LEAST, Stopped};
pub use test::{set_test, set_test_offset, test_instant, test_now, test_offset, testing};
