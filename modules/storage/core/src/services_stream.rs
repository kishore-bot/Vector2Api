//! The services of uploads and of the flows, as the SDK calls them. Argument 0 is the
//! entry, argument 1 the asker, as in `services.rs`.

use bytes::Bytes;
use v2_sdk::{Call, Error, Out, Reply, Val, Work};

use crate::backend::{Backend, Reader};
use crate::ops_streams::Seat;
use crate::range;
use crate::services::{done, head, null, refuse};
use crate::storage::Storage;

/// `storage.begin/1`: `[entry, asker, path]` -> INT, the upload.
pub fn begin<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, path)) => done(async move {
            let id = storage.begin(&who, &entry, &path).await?;
            Ok(Reply::Value(Val::Int(id)))
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.write/1`: `[entry, asker, upload, data]` -> NULL.
pub fn write<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.int(2)?, Bytes::from(args.bytes(3)?.to_vec())))
    });
    match read {
        Ok((entry, who, id, data)) => done(async move {
            storage.write(&who, &entry, id, data).await?;
            Ok(null())
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.end/1`: `[entry, asker, upload, keep]` -> NULL.
pub fn end<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.int(2)?, args.bool(3)?))
    });
    match read {
        Ok((entry, who, id, keep)) => done(async move {
            storage.end(&who, &entry, id, keep).await?;
            Ok(null())
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.open/1`: `[entry, asker, path, start?, end?]`, a flow of BYTES.
/// `start` and `end` (excluded) read a range.
pub fn open<B: Backend>(call: Call<Storage<B>>, out: Out) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        let start = if args.is_null(3) { None } else { Some(args.int(3)?) };
        let end = if args.is_null(4) { None } else { Some(args.int(4)?) };
        Ok((entry, who, args.text(2)?.to_owned(), range::from_parts(start, end)?))
    });
    match read {
        Ok((entry, who, path, range)) => done(async move {
            let (seat, reader) = storage.open(&who, &entry, &path, range).await?;
            pieces(seat, reader, out).await
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.read_link/1`: `[entry, link, start?, end?]`, a flow of BYTES. No
/// asker: the link is the permission.
pub fn read_link<B: Backend>(call: Call<Storage<B>>, out: Out) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let start = if args.is_null(2) { None } else { Some(args.int(2)?) };
        let end = if args.is_null(3) { None } else { Some(args.int(3)?) };
        Ok((args.text(0)?.to_owned(), args.text(1)?.to_owned(), range::from_parts(start, end)?))
    });
    match read {
        Ok((entry, text, range)) => done(async move {
            let (seat, reader) = storage.read_link(&entry, &text, range).await?;
            pieces(seat, reader, out).await
        }),
        Err(error) => refuse(error),
    }
}

/// Sends the file piece by piece; a send waits while the reader is behind. A
/// read that fails ends the flow with its error, never like a normal end.
async fn pieces(seat: Seat, mut reader: Box<dyn Reader>, mut out: Out) -> Result<Reply, Error> {
    let _seat = seat;
    while let Some(piece) = reader.next().await? {
        // No copy when the piece owns its block.
        out.send(Val::Bytes(Vec::from(piece))).await?;
    }
    Ok(Reply::Nothing)
}

/// `storage.sizes/1`: `[entry, asker, folder]`, a flow of `[path TEXT, size
/// INT]`, the sizes from the same listing.
pub fn sizes<B: Backend>(call: Call<Storage<B>>, mut out: Out) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, folder)) => done(async move {
            for (name, size) in storage.sizes(&who, &entry, &folder).await? {
                out.send(Val::List(vec![Val::Text(name), crate::services::int(size)])).await?;
            }
            Ok(Reply::Nothing)
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.list/1`: `[entry, asker, folder]`, a flow of TEXT, one path each.
pub fn list<B: Backend>(call: Call<Storage<B>>, mut out: Out) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, folder)) => done(async move {
            for name in storage.list(&who, &entry, &folder).await? {
                out.send(Val::Text(name)).await?;
            }
            Ok(Reply::Nothing)
        }),
        Err(error) => refuse(error),
    }
}
