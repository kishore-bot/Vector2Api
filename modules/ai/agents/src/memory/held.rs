//! The notes of the memory book: what the tests of the loop read and write. An app
//! without a database has no memory, so nothing else comes here.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

use v2_db_use::Time;

use super::Note;
use super::book::Vectored;

#[derive(Default)]
pub(crate) struct Held {
    /// `(tenant, user, note)`, the newest last.
    notes: Mutex<Vec<(String, String, Note)>>,
    /// `(model, vector)` by the id of the note.
    vectors: Mutex<HashMap<String, (String, Vec<u8>)>>,
    /// How often notes were read: none for an agent without memory.
    pub(crate) reads: AtomicU64,
}

impl Held {
    fn all(&self) -> std::sync::MutexGuard<'_, Vec<(String, String, Note)>> {
        self.notes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, tenant: &str, user: &str, text: &str, seconds: i64, most: i64) -> Option<Note> {
        let now = Time::now().0;
        let mut all = self.all();
        all.retain(|(_, _, note)| note.expires > now);
        let have = all.iter().filter(|(t, u, _)| t == tenant && u == user).count();
        if i64::try_from(have).unwrap_or(i64::MAX) >= most {
            return None;
        }
        let id = format!("n{now}-{}", all.len());
        let expires = now + seconds * 1_000_000;
        let note = Note { id, text: text.to_owned(), made: now, expires };
        all.push((tenant.to_owned(), user.to_owned(), note.clone()));
        Some(note)
    }

    pub(crate) fn list(&self, tenant: &str, user: &str, most: i64) -> Vec<Note> {
        self.reads.fetch_add(1, Relaxed);
        let now = Time::now().0;
        let all = self.all();
        let own = all.iter().rev().filter(|(t, u, note)| t == tenant && u == user && note.expires > now);
        own.take(usize::try_from(most).unwrap_or(0)).map(|(_, _, note)| note.clone()).collect()
    }

    fn vectors(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, Vec<u8>)>> {
        self.vectors.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn vectored(&self, tenant: &str, user: &str, most: i64) -> Vec<Vectored> {
        let notes = self.list(tenant, user, most);
        let vectors = self.vectors();
        notes
            .into_iter()
            .map(|note| {
                let (model, vector) = vectors.get(&note.id).cloned().unwrap_or_default();
                Vectored { note, vector, model }
            })
            .collect()
    }

    pub(crate) fn set_vector(&self, tenant: &str, user: &str, id: &str, model: &str, vector: &[u8]) {
        let owned = self.all().iter().any(|(t, u, note)| t == tenant && u == user && note.id == id);
        if owned {
            self.vectors().insert(id.to_owned(), (model.to_owned(), vector.to_vec()));
        }
    }

    /// Removes one note of the user, or all, and says how many.
    pub(crate) fn drop_of(&self, tenant: &str, user: &str, id: Option<&str>) -> i64 {
        let mut all = self.all();
        let before = all.len();
        all.retain(|(t, u, note)| t != tenant || u != user || id.is_some_and(|id| note.id != id));
        self.vectors().retain(|id, _| all.iter().any(|(_, _, note)| note.id == *id));
        i64::try_from(before - all.len()).unwrap_or(0)
    }
}
