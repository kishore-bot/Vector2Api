//! The changes of the signing key (`vector2 login rotate-key`).

use super::Step;

/// One change. The private key is sealed with `login.data`.
#[derive(Clone)]
pub(crate) struct SigningKey {
    pub(crate) generation: i64,
    pub(crate) starts: i64,
    pub(crate) alone: bool,
    pub(crate) sealed: String,
}

pub(crate) trait SigningStore {
    /// Every change that is kept.
    fn signing_keys(&self) -> Step<'_, Vec<SigningKey>>;
    /// `false`: a change of this generation is there already.
    fn add_signing_key<'a>(&'a self, key: &'a SigningKey) -> Step<'a, bool>;
    fn remove_signing_key(&self, generation: i64) -> Step<'_, ()>;
}
