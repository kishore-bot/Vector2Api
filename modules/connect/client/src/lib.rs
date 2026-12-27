//! The one outgoing HTTPS client of the modules. A part: linked in, with no module
//! type and no service of its own. No provider knowledge is in it.
//!
//! ```ignore
//! let client = v2_client::Client::new(v2_client::Options::default())?;
//! let request = v2_client::Request::post("https://api.example.com/v1/run")
//!     .header("authorization", &format!("Bearer {key}"))?
//!     .body(bytes);
//! let mut response = client.send(request).await?;
//! let body = response.body().read_all(1 << 20).await?;
//! ```
//!
//! What it does: HTTPS, or HTTP only to a loopback address; no redirect; no user name
//! or password in a URL; pooled HTTP/1.1 and HTTP/2 connections, with a limit for
//! each host and an idle time; three time limits (connect, first byte, whole request);
//! dropping a future or a body stops the request; an optional rule that refuses
//! private addresses after name lookup, and connects to exactly the checked address.
//! Errors carry a fixed text and say whether the server may have got the request.

mod address;
mod body;
mod client;
mod dial;
mod error;
mod host;
mod options;
mod request;
mod response;
mod sender;
mod target;
mod test_guard;
mod tls;

pub use body::Body;
pub use client::Client;
pub use error::{Error, Kind};
pub use options::Options;
pub use request::{MAX_REQUEST_BODY, Request};
pub use response::Response;
