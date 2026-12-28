//! Recall by meaning: `Memory(by="meaning")`. The vector of a note is made when it
//! is stored, or at a later recall when that did not work (a provider that was
//! down, a note from before, another model). A user has at most 1,000 notes, so
//! they are compared here, on every database, without a vector index.
//!
//! Nothing here fails a run or a stored note: without the provider the newest
//! notes are given. Only notes that passed the check for secrets are stored, so
//! only those reach the provider, redacted by the gateway as its profile says.

use std::time::Duration;

use tokio::time::timeout;
use v2_sdk::Error;

use super::Note;
use super::book::{Notes, Vectored};
use crate::run::Doors;
use crate::who::Who;

/// The embedding model of `[agents] memory_profile`, read at the start.
#[derive(Clone, Debug)]
pub(crate) struct Embedder {
    pub(crate) profile: String,
    pub(crate) model: String,
    /// The `embedding_max_input` of the profile: what one call may hold.
    pub(crate) most_input: usize,
}

/// The most notes of one user (`[agents] memory_notes`).
const HELD: i64 = 1000;
/// The most texts of one call of the gateway.
const MOST_TEXTS: usize = 128;
/// The most newest notes beside the closest ones.
const NEWEST: usize = 3;
const STORE_WAIT: Duration = Duration::from_secs(3);
const RECALL_WAIT: Duration = Duration::from_secs(10);

/// The vector of one note that was just stored.
pub(crate) async fn keep<N: Notes, D: Doors>(book: &N, doors: &D, who: &Who, note: &Note) {
    let Some(embedder) = doors.embedder() else { return };
    let Ok(Ok(vectors)) = timeout(STORE_WAIT, doors.embed(who, &[&note.text])).await else {
        doors.warn("agents: a note is stored without its vector; a later recall makes it");
        return;
    };
    if let Some(vector) = vectors.first() {
        store(book, doors, who, &note.id, &embedder.model, vector).await;
    }
}

async fn store<N: Notes, D: Doors>(book: &N, doors: &D, who: &Who, id: &str, model: &str, vector: &[u8]) {
    if let Err(error) = book.set_vector(&who.tenant, &who.user, id, model, vector).await {
        doors.warn(&format!("agents: the vector of a note was not stored ({})", error.code()));
    }
}

/// The texts of one call: the question, then the notes without a vector of this
/// model, the newest first, as many as the model takes. The second value is the
/// place of each such note.
fn call_of<'a>(question: &'a str, notes: &'a [Vectored], embedder: &Embedder) -> (Vec<&'a str>, Vec<usize>) {
    // The gateway counts `32 + bytes + 16` for each text; a tenth is left for
    // what redaction adds.
    let budget = embedder.most_input - embedder.most_input / 10;
    let question = &question[..question.floor_char_boundary(budget.saturating_sub(48))];
    let (mut texts, mut places, mut size) = (vec![question], Vec::new(), question.len() + 48);
    for (at, one) in notes.iter().enumerate() {
        let cost = one.note.text.len() + 16;
        let stale = one.vector.is_empty() || one.model != embedder.model;
        if stale && size + cost <= budget && texts.len() < MOST_TEXTS {
            texts.push(&one.note.text);
            places.push(at);
            size += cost;
        }
    }
    (texts, places)
}

/// The cosine of two vectors of little-endian f32 of the same length.
pub(crate) fn cosine(one: &[u8], other: &[u8]) -> f32 {
    fn numbers(bytes: &[u8]) -> impl Iterator<Item = f32> {
        bytes.as_chunks::<4>().0.iter().map(|four| f32::from_le_bytes(*four))
    }
    let (mut dot, mut first, mut second) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (a, b) in numbers(one).zip(numbers(other)) {
        dot += a * b;
        first += a * a;
        second += b * b;
    }
    let norms = (first * second).sqrt();
    if norms > 0.0 { dot / norms } else { 0.0 }
}

/// `most` notes: the closest to the question first, then the newest of the rest.
/// At least a quarter, and at most [`NEWEST`], are left for the newest.
/// `notes` are the newest first.
pub(crate) fn pick(notes: Vec<Vectored>, question: &[u8], model: &str, most: usize) -> Vec<Note> {
    let mut scored: Vec<(f32, usize)> = notes
        .iter()
        .enumerate()
        .filter(|(_, one)| one.model == model && one.vector.len() == question.len())
        .map(|(at, one)| (cosine(question, &one.vector), at))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.truncate(most - NEWEST.min(most / 4));
    let mut left: Vec<Option<Note>> = notes.into_iter().map(|one| Some(one.note)).collect();
    let mut chosen: Vec<Note> = scored.iter().filter_map(|&(_, at)| left[at].take()).collect();
    let rest = most.saturating_sub(chosen.len());
    chosen.extend(left.into_iter().flatten().take(rest));
    chosen
}

/// The notes for a run that asks `question`. `left` is what the run still has.
pub(crate) async fn recall<N: Notes, D: Doors>(
    book: &N,
    doors: &D,
    who: &Who,
    question: &str,
    most: i64,
    left: Duration,
) -> Result<Vec<Note>, Error> {
    let Some(embedder) = doors.embedder() else {
        return book.notes(&who.tenant, &who.user, most).await;
    };
    let mut notes = book.vectored(&who.tenant, &who.user, HELD).await?;
    // A user without notes costs no call.
    if notes.is_empty() {
        return Ok(Vec::new());
    }
    let most = usize::try_from(most).unwrap_or(0);
    let (texts, places) = call_of(question, &notes, embedder);
    let answer = timeout(RECALL_WAIT.min(left / 2), doors.embed(who, &texts)).await;
    let vectors = match answer {
        Ok(Ok(vectors)) if vectors.len() == texts.len() => vectors,
        _ => {
            doors.warn("agents: the question could not be embedded; the newest notes are given");
            return Ok(notes.into_iter().take(most).map(|one| one.note).collect());
        }
    };
    let Some((asked, made)) = vectors.split_first() else { return Ok(Vec::new()) };
    for (&at, vector) in places.iter().zip(made) {
        store(book, doors, who, &notes[at].note.id, &embedder.model, vector).await;
        notes[at].vector.clone_from(vector);
        notes[at].model.clone_from(&embedder.model);
    }
    // The same name with another size: drop it, so the next recall makes it again.
    for one in &notes {
        if one.model == embedder.model && one.vector.len() != asked.len() {
            store(book, doors, who, &one.note.id, "", &[]).await;
        }
    }
    Ok(pick(notes, asked, &embedder.model, most))
}

#[cfg(test)]
#[path = "meaning_tests.rs"]
mod tests;
