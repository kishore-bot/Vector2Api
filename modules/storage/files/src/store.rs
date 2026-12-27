//! The calls to the storage module. The trait holds what the rules of WebDAV need,
//! so they are tested without one. Flows are handled by the services.

use v2_sdk::{Ask, Error, Flow, Reader, Reply, Uses, Val};

/// `who` is the asker of the request.
pub(crate) trait Files {
    async fn get(&self, who: &Val, path: &str) -> Result<Vec<u8>, Error>;
    async fn delete(&self, who: &Val, path: &str) -> Result<(), Error>;
    /// The size, or `None` when there is no file.
    async fn size(&self, who: &Val, path: &str) -> Result<Option<u64>, Error>;
    /// Every file below `folder`; "" is all files of the tenant.
    async fn list(&self, who: &Val, folder: &str) -> Result<Vec<String>, Error>;
    /// The same with the size of each file, from one listing.
    async fn sizes(&self, who: &Val, folder: &str) -> Result<Vec<(String, u64)>, Error>;
    /// The bytes of all files of the tenant.
    async fn used(&self, who: &Val) -> Result<u64, Error>;
    /// A file written piece by piece: it is there only once `end` keeps it.
    async fn begin(&self, who: &Val, path: &str) -> Result<i64, Error>;
    async fn write(&self, who: &Val, upload: i64, data: Vec<u8>) -> Result<(), Error>;
    async fn end(&self, who: &Val, upload: i64, keep: bool) -> Result<(), Error>;
    /// Copies a file piece by piece.
    async fn copy(&self, who: &Val, from: &str, to: &str) -> Result<(), Error>;
}

/// The storage module of the app, on the entry of the settings.
pub(crate) struct Storage {
    entry: String,
    get: Ask,
    delete: Ask,
    stat: Ask,
    list: Reader,
    begin: Ask,
    write: Ask,
    end: Ask,
    open: Reader,
    read_link: Reader,
    link_stat: Ask,
    used: Ask,
    sizes: Reader,
}

fn odd(service: &str) -> Error {
    Error::failed("storage", format!("{service} gave an answer of an unknown form. Update the storage module"))
}

/// `start` and `end` of a range, or two nulls for the whole file.
fn bounds(span: Option<(u64, u64)>) -> [Val; 2] {
    let number = |value: u64| Val::Int(i64::try_from(value).unwrap_or(i64::MAX));
    span.map_or([Val::Null, Val::Null], |(start, end)| [number(start), number(end)])
}

/// The bytes of the items of a block of a flow of BYTES.
pub(crate) fn pieces(values: impl Iterator<Item = Val>) -> Result<Vec<Vec<u8>>, Error> {
    values
        .map(|value| match value {
            Val::Bytes(bytes) => Ok(bytes),
            _ => Err(odd("a flow of storage")),
        })
        .collect()
}

impl Storage {
    /// The places are those of `uses` in module.toml.
    pub(crate) fn open(uses: Uses, entry: String) -> Result<Self, Error> {
        Ok(Self {
            entry,
            get: uses.ask(0)?,
            delete: uses.ask(1)?,
            stat: uses.ask(2)?,
            list: uses.reader(3)?,
            begin: uses.ask(4)?,
            write: uses.ask(5)?,
            end: uses.ask(6)?,
            open: uses.reader(7)?,
            read_link: uses.reader(8)?,
            link_stat: uses.ask(9)?,
            used: uses.ask(10)?,
            sizes: uses.reader(11)?,
        })
    }

    /// `[entry, asker, rest..]`.
    fn args(&self, who: &Val, rest: impl IntoIterator<Item = Val>) -> Val {
        Val::list([Val::from(&*self.entry), who.clone()].into_iter().chain(rest))
    }

    /// The flow of a file, or of the bytes from `start` to before `end`.
    pub(crate) async fn stream(&self, who: &Val, path: &str, span: Option<(u64, u64)>) -> Result<Flow, Error> {
        let [start, end] = bounds(span);
        self.open.open(self.args(who, [Val::from(path), start, end])).await
    }

    /// The flow behind a signed link, or a part of it. The link is checked by
    /// the storage module.
    pub(crate) async fn linked(&self, link: &str, span: Option<(u64, u64)>) -> Result<Flow, Error> {
        let [start, end] = bounds(span);
        self.read_link.open(Val::list([Val::from(&*self.entry), Val::from(link), start, end])).await
    }

    /// The size and the mark of the file of a signed link.
    pub(crate) async fn link_stat(&self, link: &str) -> Result<(u64, Option<String>), Error> {
        let args = Val::list([Val::from(&*self.entry), Val::from(link)]);
        let Reply::Value(Val::List(items)) = self.link_stat.ask(args).await? else {
            return Err(odd("storage.link_stat/1"));
        };
        match (items.first(), items.get(2)) {
            (Some(Val::Int(size)), etag) => {
                let etag = match etag {
                    Some(Val::Text(etag)) => Some(etag.clone()),
                    _ => None,
                };
                Ok((u64::try_from(*size).unwrap_or(0), etag))
            }
            _ => Err(odd("storage.link_stat/1")),
        }
    }
}

impl Files for Storage {
    async fn get(&self, who: &Val, path: &str) -> Result<Vec<u8>, Error> {
        match self.get.ask(self.args(who, [Val::from(path)])).await? {
            Reply::Bytes(data) | Reply::Value(Val::Bytes(data)) => Ok(data),
            _ => Err(odd("storage.get/1")),
        }
    }

    async fn delete(&self, who: &Val, path: &str) -> Result<(), Error> {
        self.delete.ask(self.args(who, [Val::from(path)])).await.map(drop)
    }

    async fn size(&self, who: &Val, path: &str) -> Result<Option<u64>, Error> {
        match self.stat.ask(self.args(who, [Val::from(path)])).await? {
            Reply::Nothing => Ok(None),
            Reply::Value(Val::List(items)) => match items.first() {
                Some(Val::Int(size)) => Ok(u64::try_from(*size).ok()),
                _ => Err(odd("storage.stat/1")),
            },
            _ => Err(odd("storage.stat/1")),
        }
    }

    async fn list(&self, who: &Val, folder: &str) -> Result<Vec<String>, Error> {
        let mut flow = self.list.open(self.args(who, [Val::from(folder)])).await?;
        let mut paths = Vec::new();
        while let Some(block) = flow.next().await? {
            for value in block.values() {
                let Val::Text(path) = value else { return Err(odd("storage.list/1")) };
                paths.push(path);
            }
        }
        Ok(paths)
    }

    async fn sizes(&self, who: &Val, folder: &str) -> Result<Vec<(String, u64)>, Error> {
        let mut flow = self.sizes.open(self.args(who, [Val::from(folder)])).await?;
        let mut found = Vec::new();
        while let Some(block) = flow.next().await? {
            for value in block.values() {
                let Val::List(pair) = value else { return Err(odd("storage.sizes/1")) };
                match <[Val; 2]>::try_from(pair) {
                    Ok([Val::Text(path), Val::Int(size)]) => found.push((path, u64::try_from(size).unwrap_or(0))),
                    _ => return Err(odd("storage.sizes/1")),
                }
            }
        }
        Ok(found)
    }

    async fn used(&self, who: &Val) -> Result<u64, Error> {
        match self.used.ask(self.args(who, [])).await? {
            Reply::Value(Val::Int(used)) => Ok(u64::try_from(used).unwrap_or(0)),
            _ => Err(odd("storage.used/1")),
        }
    }

    async fn begin(&self, who: &Val, path: &str) -> Result<i64, Error> {
        match self.begin.ask(self.args(who, [Val::from(path)])).await? {
            Reply::Value(Val::Int(upload)) => Ok(upload),
            _ => Err(odd("storage.begin/1")),
        }
    }

    async fn write(&self, who: &Val, upload: i64, data: Vec<u8>) -> Result<(), Error> {
        self.write.ask(self.args(who, [Val::Int(upload), Val::Bytes(data)])).await.map(drop)
    }

    async fn end(&self, who: &Val, upload: i64, keep: bool) -> Result<(), Error> {
        self.end.ask(self.args(who, [Val::Int(upload), Val::Bool(keep)])).await.map(drop)
    }

    async fn copy(&self, who: &Val, from: &str, to: &str) -> Result<(), Error> {
        let mut flow = self.stream(who, from, None).await?;
        let upload = self.begin(who, to).await?;
        let written: Result<(), Error> = async {
            while let Some(block) = flow.next().await? {
                for piece in pieces(block.values())? {
                    self.write(who, upload, piece).await?;
                }
            }
            Ok(())
        }
        .await;
        let end = self.end(who, upload, written.is_ok()).await;
        // The first error is the one to tell.
        written?;
        end
    }
}
