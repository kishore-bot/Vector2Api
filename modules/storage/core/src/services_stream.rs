//! The services of uploads and streams, as the SDK calls them. Argument 0 is the
//! entry, argument 1 the asker, as in `services.rs`.

use bytes::Bytes;
use v2_sdk::{Call, Reply, Val, Work};

use crate::backend::Backend;
use crate::range;
use crate::services::{done, head, int, null, refuse};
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

/// `storage.open/1`: `[entry, asker, path, start?, end?]` -> `[stream, size]`.
/// `start` and `end` (excluded) read a range; the size is that of the whole file.
pub fn open<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        let start = if args.is_null(3) { None } else { Some(args.int(3)?) };
        let end = if args.is_null(4) { None } else { Some(args.int(4)?) };
        Ok((entry, who, args.text(2)?.to_owned(), range::from_parts(start, end)?))
    });
    match read {
        Ok((entry, who, path, range)) => done(async move {
            let (id, size) = storage.open(&who, &entry, &path, range).await?;
            Ok(Reply::Value(Val::List(vec![Val::Int(id), int(size)])))
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.next/1`: `[entry, asker, stream, close]` -> BYTES or NULL.
pub fn next<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.int(2)?, args.bool(3)?))
    });
    match read {
        Ok((entry, who, id, close)) => done(async move {
            Ok(match storage.next(&who, &entry, id, close).await? {
                // The SDK takes a vector. No copy when the piece owns its block.
                Some(piece) => Reply::Bytes(Vec::from(piece)),
                None => null(),
            })
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.read_link/1`: `[entry, link]` -> `[stream, size]`. No asker: the link is the permission.
pub fn read_link<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), args.text(1)?.to_owned())));
    match read {
        Ok((entry, text)) => done(async move {
            let (id, size) = storage.read_link(&entry, &text).await?;
            Ok(Reply::Value(Val::List(vec![Val::Int(id), int(size)])))
        }),
        Err(error) => refuse(error),
    }
}
