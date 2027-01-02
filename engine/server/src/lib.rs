//! Puts an application on the network: HTTP/3, and HTTP/1.1 and HTTP/2 on the
//! same port. A program without Python and the Python bridge both start here.

// Printing does not panic when the reader is gone.
#[path = "../../cli/src/quiet.rs"]
#[macro_use]
mod quiet;

mod dev_cert;
mod service_certs;
mod host;
#[cfg(unix)]
pub mod seats;
#[cfg(not(unix))]
#[path = "seats_none.rs"]
pub mod seats;
mod signals;
mod site;
#[cfg(unix)]
pub mod last_end;
#[cfg(unix)]
pub mod workers;

pub use host::{Host, OpenReader, StatsReader};
pub use service_certs::{FOLDER as SERVICE_CERTIFICATES, make_service_certificates};
pub use signals::Signals;
pub use site::{Site, address, limits};
