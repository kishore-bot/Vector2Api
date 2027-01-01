//! The HTTP side: what the door gives, what goes back, and who may come in.

mod auth;
mod gate;
mod request;
mod web;

pub(crate) use auth::{Auth, metadata};
pub(crate) use gate::{check, origin_allowed};
pub(crate) use request::{Caller, Request};
pub(crate) use web::Web;
