//! The changes of the signing key in memory.

use super::Memory;
use crate::store::{SigningKey, SigningStore, Step};

impl SigningStore for Memory {
    fn signing_keys(&self) -> Step<'_, Vec<SigningKey>> {
        self.step(|data| data.signing.clone())
    }

    fn add_signing_key<'a>(&'a self, key: &'a SigningKey) -> Step<'a, bool> {
        self.step(move |data| {
            let free = !data.signing.iter().any(|one| one.generation == key.generation);
            if free {
                data.signing.push(key.clone());
            }
            free
        })
    }

    fn remove_signing_key(&self, generation: i64) -> Step<'_, ()> {
        self.step(move |data| data.signing.retain(|one| one.generation != generation))
    }
}
