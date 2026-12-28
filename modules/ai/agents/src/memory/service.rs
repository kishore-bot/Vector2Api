//! The services of the notes for the app: the caller's own notes only. The tenant
//! and the user come from the engine, never from the call.

use v2_sdk::{Call, Error, Val, Work};

use super::book::Notes;
use super::{Note, Refused, remember as store};
use crate::core::Core;
use crate::errors::{conflict, invalid, not_ready};
use crate::service::{Shared, serve, text};

/// The most notes of one listing: the hard limit of `[agents] memory_notes`.
const LISTED: i64 = 1000;

/// `[id, text, made, expires]`, the times in microseconds since 1970.
fn cell(note: &Note) -> Val {
    let (id, text) = (Val::from(note.id.as_str()), Val::from(note.text.as_str()));
    Val::list([id, text, Val::Int(note.made), Val::Int(note.expires)])
}

fn stored(core: &Core) -> Result<(), Error> {
    if core.durable() { Ok(()) } else { Err(not_ready("the memory of agents needs a database; add [db]")) }
}

/// `[asker, text, days]` -> the note. `days` NULL is `[agents] memory_days`.
pub(crate) fn remember(call: Call<Shared>) -> Work {
    serve(
        call,
        3,
        |args| {
            let days = if args.is_null(2) { 0 } else { args.int(2)? };
            // 0 stands for the default only when nothing was given.
            if !args.is_null(2) && days == 0 {
                return Err(invalid("A note lives from 1 to 365 days."));
            }
            Ok((text(args, 1)?, days))
        },
        async |core, who, (note, days)| {
            stored(&core)?;
            match store(&core.books, &*core, &who, core.settings.memory(), &note, days).await? {
                Ok(note) => Ok(cell(&note)),
                Err(refused @ Refused::Full) => Err(conflict(refused.why())),
                Err(refused) => Err(invalid(refused.why())),
            }
        },
    )
}

/// `[asker]` -> the caller's notes, the newest first.
pub(crate) fn list(call: Call<Shared>) -> Work {
    serve(
        call,
        1,
        |_| Ok(()),
        async |core, who, ()| {
            stored(&core)?;
            let notes = core.books.notes(&who.tenant, &who.user, LISTED).await?;
            Ok(Val::list(notes.iter().map(cell)))
        },
    )
}

/// `[asker, id]` -> whether a note of the caller was removed.
pub(crate) fn forget(call: Call<Shared>) -> Work {
    serve(
        call,
        2,
        |args| text(args, 1),
        async |core, who, id| {
            stored(&core)?;
            Ok(Val::Bool(core.books.forget_note(&who.tenant, &who.user, &id).await?))
        },
    )
}

/// `[asker]` -> how many notes of the caller were removed.
pub(crate) fn forget_all(call: Call<Shared>) -> Work {
    serve(
        call,
        1,
        |_| Ok(()),
        async |core, who, ()| {
            stored(&core)?;
            Ok(Val::Int(core.books.forget_notes(&who.tenant, &who.user).await?))
        },
    )
}
