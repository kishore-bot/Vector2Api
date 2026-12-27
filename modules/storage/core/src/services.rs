//! The services of a storage module for whole files, as the SDK calls them. Each
//! one reads its arguments into owned values first, because the work may wait
//! for a disk or a provider. Argument 0 is the entry, argument 1 the asker.

use std::future::Future;

use bytes::Bytes;
use v2_sdk::{Args, Call, Error, Reply, Val, Work};

use crate::asker::{self, Asker};
use crate::backend::Backend;
use crate::mime;
use crate::storage::Storage;

/// The entry and the asker: the first two arguments of every service.
pub(crate) fn head(args: &Args<'_>) -> Result<(String, Option<Asker>), Error> {
    Ok((args.text(0)?.to_owned(), asker::from_arg(args, 1)?))
}

/// A service's work, once its arguments are read.
pub(crate) fn done(work: impl Future<Output = Result<Reply, Error>> + 'static) -> Work {
    Box::pin(work)
}

/// A service whose arguments were wrong: its work answers the error.
pub(crate) fn refuse(error: Error) -> Work {
    Box::pin(async move { Err(error) })
}

/// NULL, as a cell.
pub(crate) fn null() -> Reply {
    Reply::Value(Val::Null)
}

/// A count or a size as an INT cell. Values above `i64::MAX` cannot occur for sizes.
pub(crate) fn int(value: u64) -> Val {
    Val::Int(i64::try_from(value).unwrap_or(i64::MAX))
}

/// `storage.put/1`: `[entry, asker, path, data]` -> NULL.
pub fn put<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned(), Bytes::from(args.bytes(3)?.to_vec())))
    });
    match read {
        Ok((entry, who, path, data)) => done(async move {
            storage.put(&who, &entry, &path, data).await?;
            Ok(null())
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.get/1`: `[entry, asker, path]` -> BYTES.
pub fn get<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, path)) => done(async move { storage.get(&who, &entry, &path).await.map(Reply::Bytes) }),
        Err(error) => refuse(error),
    }
}

/// `storage.size/1`: `[entry, asker, path]` -> INT or NULL.
pub fn size<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, path)) => done(async move {
            let size = storage.size(&who, &entry, &path).await?;
            Ok(Reply::Value(size.map_or(Val::Null, int)))
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.delete/1`: `[entry, asker, path]` -> NULL.
pub fn delete<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, path)) => done(async move {
            storage.delete(&who, &entry, &path).await?;
            Ok(null())
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.stat/1`: `[entry, asker, path]` -> NULL or `[size INT, type TEXT,
/// etag TEXT or NULL]`. A range of `storage.open/1` is chosen from the size.
pub fn stat<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned()))
    });
    match read {
        Ok((entry, who, path)) => done(async move {
            let Some(found) = storage.stat(&who, &entry, &path).await? else {
                return Ok(null());
            };
            let etag = found.etag.map_or(Val::Null, Val::Text);
            let kind = Val::Text(mime::of(&path).to_owned());
            Ok(Reply::Value(Val::List(vec![int(found.size), kind, etag])))
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.link/1`: `[entry, asker, path, seconds, share]` -> TEXT.
pub fn link<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| {
        let (entry, who) = head(&args)?;
        Ok((entry, who, args.text(2)?.to_owned(), args.int(3)?, args.bool(4)?))
    });
    match read {
        Ok((entry, who, path, seconds, share)) => done(async move {
            let url = storage.link(&who, &entry, &path, seconds, share).await?;
            Ok(Reply::Value(Val::Text(url)))
        }),
        Err(error) => refuse(error),
    }
}

/// `storage.used/1`: `[entry, asker]` -> INT, the bytes of all files of the tenant.
pub fn used<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| head(&args));
    match read {
        Ok((entry, who)) => done(async move { Ok(Reply::Value(int(storage.used(&who, &entry).await?))) }),
        Err(error) => refuse(error),
    }
}

/// `storage.link_stat/1`: `[entry, link]` -> `[size INT, type TEXT, etag TEXT or
/// NULL]`. No asker: the link is the permission. A missing file is `E_NOT_FOUND`.
pub fn link_stat<B: Backend>(call: Call<Storage<B>>) -> Work {
    let storage = call.instance().clone();
    let read = call.args().and_then(|args| Ok((args.text(0)?.to_owned(), args.text(1)?.to_owned())));
    match read {
        Ok((entry, text)) => done(async move {
            let (found, path) = storage.link_stat(&entry, &text).await?;
            let etag = found.etag.map_or(Val::Null, Val::Text);
            let kind = Val::Text(mime::of(&path).to_owned());
            Ok(Reply::Value(Val::List(vec![int(found.size), kind, etag])))
        }),
        Err(error) => refuse(error),
    }
}
