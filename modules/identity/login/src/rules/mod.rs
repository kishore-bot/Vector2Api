//! The rules that need no database. Each file is one rule.

pub(crate) mod access;
pub(crate) mod api_key;
pub(crate) mod cbor;
pub(crate) mod cose;
pub(crate) mod duration;
pub(crate) mod lockout;
pub(crate) mod origin;
pub(crate) mod password;
pub(crate) mod permission;
pub(crate) mod refresh;
pub(crate) mod ring;
pub(crate) mod seal;
pub(crate) mod tenant;
pub(crate) mod totp;
pub(crate) mod username;
pub(crate) mod webauthn;
