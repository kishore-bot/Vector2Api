//! Flows that cross modules. A module gives its own number to the engine only;
//! whoever reads the flow gets a number of the engine, and the table says which
//! module gives it, who reads it and for which tenant.
//!
//! - [`table`]: the numbers, the owners, the limits and the idle time.
//! - [`open`]: a new flow, from a flow service or from the answer of a call.
//! - [`engine`]: the flows that the engine itself gives (`engine.open/1`).
//! - [`next`]: one ask for items, and the close.
//! - [`reader`]: the reader of the engine.
//! - [`sweep`]: closes the flows that nobody asks for.

mod engine;
mod next;
mod open;
mod reader;
mod sweep;
mod table;

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, OnceLock};

pub(crate) use next::{To, ask_close, ask_next, end_module, settle};
pub(crate) use engine::ask_engine;
pub(crate) use open::ask_open;
pub use reader::{Block, FlowReader, holds_flow};
pub(crate) use table::{By, Entry};

use sweep::Sweeper;
use table::Table;

/// The flows of one set.
pub(crate) struct Flows {
    /// Made for the first flow: an app without flows pays nothing.
    table: OnceLock<Table>,
    /// The open flows of each provider.
    counts: Box<[Arc<AtomicUsize>]>,
    sweeper: Sweeper,
    engine: engine::Given,
}

impl Flows {
    pub(crate) fn new(providers: usize) -> Self {
        Self {
            table: OnceLock::new(),
            counts: (0..providers).map(|_| Arc::default()).collect(),
            sweeper: Sweeper::default(),
            engine: engine::Given::default(),
        }
    }

    fn table(&self) -> &Table {
        self.table.get_or_init(Table::new)
    }

    /// Stops the idle watch. Called before the modules close, and returns only
    /// when the watch calls no module any more.
    pub(crate) fn stop(&self) {
        self.sweeper.stop();
    }
}
