//! What every part of the engine shares: the answer, errors, limits and the
//! trace of a request. No routes and no network.

mod answer;
pub mod cookies;
pub mod error;
pub mod etag;
pub mod limits;
mod login_age;
pub mod parent;
pub mod profile;
pub mod pulse;
mod refusal;
pub mod request_id;
pub mod stamp;
mod startup;
pub mod tally;

pub use answer::{Broken, Parts, Response, response_header, Trailers};
pub use error::Error;
pub use refusal::{ErrorForm, ErrorPart};
pub use login_age::login_age;
pub use limits::{Gate, TenantLimits, Tenants};
pub use startup::StartupError;
