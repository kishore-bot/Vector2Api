//! The command line of the engine, without Python: reads the arguments, holds
//! the texts, watches the files, and runs the dev supervisor. The Python crate
//! (`cli.rs`) imports and runs the app.

mod args;
mod args_modules;
mod args_new;
mod args_tools;
pub mod batch;
pub mod catalog;
pub mod commands;
mod edit;
pub mod modules;
pub mod programs;
pub mod scaffold;
pub mod dev;
mod link;
mod supervise;
mod target;
pub mod texts;
mod version;
mod watch;

pub use args::{Check, Child, Command, Named, Serve, parse};
pub use args_new::{NewApp, NewFeature, Reshape};
pub use args_tools::{Asked, Call, Explain};
pub use commands::take_entry;
pub use dev::Plan;
pub use link::{
    Gate, Reader, VARIABLE as LINK_VARIABLE, Writer, connect_child, wait_go, watch_stops,
};
pub use modules::{Env as ModuleEnv, Job};
pub use target::Target;
pub use texts::VERSION;
