//! The engine as a Python module, `vector2._engine`. The only crate that knows
//! Python: it reads what the developer declares, and turns requests into calls.

// Printing does not panic when the reader is gone.
#[path = "../../cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod bridge;
mod checking;
mod circles;
mod cli;
mod declare;
mod errors;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod event_loop;
mod flows;
mod host;
mod imports;
mod interrupt;
mod values;

/// What `import vector2` finds.
// The event loop counts on the lock of Python. A Python without it takes the lock back.
#[pyo3::pymodule(gil_used = true)]
mod _engine {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[pymodule_init]
    fn init(module: &pyo3::Bound<'_, pyo3::types::PyModule>) -> pyo3::PyResult<()> {
        crate::event_loop::register(module)
    }

    #[pymodule_export]
    use crate::cli::main;
    #[pymodule_export]
    use crate::bridge::cells::ModuleError;
    #[pymodule_export]
    use crate::declare::{Feature, mark_contract};
    #[pymodule_export]
    use crate::flows::{FlowOf, combine, flow_with, merge};
    #[pymodule_export]
    use crate::flows::{BoundState, Flow, FlowReading, ModuleFlow, Scope, Sender, StateRun};
    #[pymodule_export]
    use crate::host::Contract;
    #[pymodule_export]
    use crate::errors::StartupError;
    #[pymodule_export]
    use crate::host::{alone, module_ask, module_call, module_drain, module_flow};
    #[pymodule_export]
    use crate::host::{test_clock, test_clock_offset, test_run, time_micros};
    #[pymodule_export]
    use crate::host::DpopKey;
    #[pymodule_export]
    use crate::host::{remote_asker, remote_asker_end, remote_scope, remote_served};
    #[pymodule_export]
    use crate::host::{App, Asker, Server, Stats, Steps};
    #[pymodule_export]
    use crate::host::{UploadBody, upload_save};
    #[pymodule_export]
    use crate::bridge::made::{Maker, handed};
    #[pymodule_export]
    use crate::bridge::kinds::{delta_of_json, delta_text, set_items};
    #[pymodule_export]
    use crate::bridge::pools::{on_pool, pool_run};
    #[pymodule_export]
    use crate::bridge::session::Session;
    #[pymodule_export]
    use crate::bridge::cookie_session::CookieSession;
    #[pymodule_export]
    use crate::bridge::typed::{TypedJson, typed_json};
    #[pymodule_export]
    use crate::declare::error_extras;
    #[pymodule_export]
    use crate::declare::put_mark;
    #[pymodule_export]
    use crate::host::RawIn;
    #[pymodule_export]
    use crate::host::{Tag, json_line, printable};
    #[pymodule_export]
    use crate::values::{Caller, ClientAddress, LastEventId, Secret, redact};
}
