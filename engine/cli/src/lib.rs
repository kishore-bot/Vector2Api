//! The command line of the engine, without Python: reads the arguments, holds
//! the texts, watches the files, and runs the dev supervisor. The Python crate
//! (`cli.rs`) imports and runs the app.

// Printing does not panic when the reader is gone.
#[path = "quiet.rs"]
#[macro_use]
mod quiet;

mod args;
mod args_advise;
mod args_checks;
mod args_config;
mod args_modules;
mod args_new;
mod args_tools;
mod audit;
pub mod batch;
pub mod catalog;
mod choose;
pub mod commands;
mod edit;
pub mod modules;
pub mod programs;
pub mod scaffold;
pub mod debug;
pub mod dev;
mod doctor;
mod link;
mod notify;
mod process;
mod pythons;
pub mod report;
mod supervise;
mod target;
mod templates;
pub mod texts;
mod trouble;
mod version;
mod watch;

pub use args::{Check, Child, Command, Named, Serve, parse};
pub use args_checks::{Audit, Doctor};
pub use audit::audit;
pub use doctor::{Facts, doctor};
pub use args_new::{NewApp, NewFeature, Reshape};
pub use args_advise::Advise;
pub use args_tools::{Asked, Call, Explain};
pub use commands::take_entry;
pub use dev::Plan;
pub use link::{
    Gate, Heard, Reader, VARIABLE as LINK_VARIABLE, Writer, connect_child, wait_go, watch_stops,
};
pub use modules::{Env as ModuleEnv, Job};
pub use target::Target;
pub use texts::VERSION;
pub use trouble::{Here, Trouble, trouble};
pub use version::REACH_VARIABLE;
pub use watch::{Stamp, stamp};
#[cfg(target_os = "linux")]
pub use templates::PARENT_VARIABLE;
