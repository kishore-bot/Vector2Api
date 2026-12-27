//! The calls to the storage module. A trait, so the rules are tested without one.

use v2_sdk::{Ask, Error, Reader, Reply, Uses, Val};

/// What an upload needs of storage. `who` is the asker of the request.
pub(crate) trait Files {
    async fn put(&self, who: &Val, path: &str, data: Vec<u8>) -> Result<(), Error>;
    async fn get(&self, who: &Val, path: &str) -> Result<Vec<u8>, Error>;
    async fn delete(&self, who: &Val, path: &str) -> Result<(), Error>;
    /// The size, or `None` when there is no file.
    async fn size(&self, who: &Val, path: &str) -> Result<Option<u64>, Error>;
    async fn list(&self, who: &Val, folder: &str) -> Result<Vec<String>, Error>;
    async fn begin(&self, who: &Val, path: &str) -> Result<i64, Error>;
    async fn write(&self, who: &Val, upload: i64, data: Vec<u8>) -> Result<(), Error>;
    async fn end(&self, who: &Val, upload: i64, keep: bool) -> Result<(), Error>;
    /// The bytes of all files of the tenant.
    async fn used(&self, who: &Val) -> Result<u64, Error>;
    /// The `[files] quota` of a tenant; `None` without the module `files`.
    async fn quota(&self) -> Result<Option<u64>, Error>;
}

/// The storage module of the app, on the entry of the settings.
pub(crate) struct Storage {
    entry: String,
    put: Ask,
    get: Ask,
    delete: Ask,
    stat: Ask,
    list: Reader,
    begin: Ask,
    write: Ask,
    end: Ask,
    used: Ask,
    quota: Option<Ask>,
}

fn odd(service: &str) -> Error {
    Error::failed("storage", format!("{service} gave an answer of an unknown form. Update the storage module"))
}

impl Storage {
    /// The places are those of `uses` in module.toml.
    pub(crate) fn open(uses: Uses, entry: String) -> Result<Self, Error> {
        Ok(Self {
            entry,
            put: uses.ask(0)?,
            get: uses.ask(1)?,
            delete: uses.ask(2)?,
            stat: uses.ask(3)?,
            list: uses.reader(4)?,
            begin: uses.ask(5)?,
            write: uses.ask(6)?,
            end: uses.ask(7)?,
            used: uses.ask(8)?,
            quota: uses.maybe_ask(9)?,
        })
    }

    /// `[entry, asker, rest..]`.
    fn args(&self, who: &Val, rest: impl IntoIterator<Item = Val>) -> Val {
        Val::list([Val::from(&*self.entry), who.clone()].into_iter().chain(rest))
    }
}

impl Files for Storage {
    async fn put(&self, who: &Val, path: &str, data: Vec<u8>) -> Result<(), Error> {
        self.put.ask(self.args(who, [Val::from(path), Val::Bytes(data)])).await.map(drop)
    }

    async fn get(&self, who: &Val, path: &str) -> Result<Vec<u8>, Error> {
        match self.get.ask(self.args(who, [Val::from(path)])).await? {
            Reply::Bytes(data) => Ok(data),
            Reply::Value(Val::Bytes(data)) => Ok(data),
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

    async fn used(&self, who: &Val) -> Result<u64, Error> {
        match self.used.ask(self.args(who, [])).await? {
            Reply::Value(Val::Int(used)) => Ok(u64::try_from(used).unwrap_or(0)),
            _ => Err(odd("storage.used/1")),
        }
    }

    async fn quota(&self) -> Result<Option<u64>, Error> {
        let Some(quota) = self.quota else { return Ok(None) };
        match quota.ask(Val::list([])).await? {
            Reply::Value(Val::Int(quota)) => Ok(Some(u64::try_from(quota).unwrap_or(0))),
            _ => Err(odd("files.quota/1")),
        }
    }
}
