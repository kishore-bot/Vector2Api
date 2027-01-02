//! The application: its routes, and the order in which a request is checked and
//! run. It does no I/O and knows nothing about the network, so any transport can
//! drive it.

mod admission;
mod dpop;
mod form;
mod grant;
mod inner;
mod jar;

pub use inner::InnerParts;
mod app;
pub mod idempotency;
mod media;
mod pieces;
pub mod native;
mod request;
mod route;
mod running;
mod service;
mod session;
mod way;
mod web;

pub use app::{App, BuildError, valid_path};
pub use dpop::Dpop;
pub use form::{AnswerForm, Frame as AnswerFrame, Piece};
pub use idempotency::{IDEMPOTENCY_KEY, Keyed, MAX_KEY};
pub use jar::Jar;
pub use pieces::{BodyFault, BodyPieces, Demand};
pub use request::{BodyRule, Call, Head, RawRequest};
pub use route::{Route, Refused};
pub use service::{Reply, Service, Still};
pub use session::{
    NoProtocol, choose_protocol,
    Frame, Incoming, Received, Sent, SessionEvent, SessionInput, SessionLimits, SessionLink,
    SessionRule,
};
pub use way::{WAY, Way};
pub use web::{Accepted, Asked, Coding, Compression, Encoded, Encoder, LanguageCatalog, Languages, PendingEncode, Version};
