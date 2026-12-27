//! `LocalBackend`: the files of one entry, under its folder. The folder is made
//! when the first file is written; a read of a missing one is "no such file".

use std::path::PathBuf;
use std::sync::Arc;

use v2_sdk::Error;
use v2_storage::error::{failed, invalid, no_file, settings as settings_error};
use v2_storage::{Backend, Budget, Fut, Jobs, Key, Kind, Range, Reader, Settings, Stat, Upload, range};

use crate::dirs::{self, Dir, disk};
use crate::list;
use crate::reader::LocalReader;
use crate::upload::LocalUpload;

pub struct LocalBackend {
    root: PathBuf,
    jobs: Jobs,
}

impl Backend for LocalBackend {
    const NAME: &'static str = "local";
    const KIND: Kind = Kind::Local;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(_settings: &Settings) -> Result<(), Error> {
        if cfg!(unix) {
            Ok(())
        } else {
            Err(settings_error("[storage] kind = \"local\" needs a Unix system for now. Windows support comes later"))
        }
    }

    fn open(settings: &Settings, jobs: Jobs, _budget: Budget) -> Result<Self, Error> {
        Self::check(settings)?;
        // The root is the app folder the engine sent, plus `[storage] path`.
        Ok(Self { root: std::path::Path::new(&settings.folder).join(&settings.path), jobs })
    }

    fn begin(&self, key: Key) -> Fut<'_, Box<dyn Upload>> {
        let root = self.root.clone();
        let jobs = self.jobs.clone();
        let upload_jobs = self.jobs.clone();
        Box::pin(async move {
            let (folders, name) = split(&key)?;
            let upload = jobs.run(move || start(&root, &folders, &name, upload_jobs)).await?;
            Ok(Box::new(upload) as Box<dyn Upload>)
        })
    }

    fn read(&self, key: Key, range: Range) -> Fut<'_, Box<dyn Reader>> {
        let root = self.root.clone();
        let jobs = self.jobs.clone();
        Box::pin(async move {
            let (folders, name) = split(&key)?;
            let reader = self.jobs.run(move || open_read(&root, &folders, &name, range, jobs)).await?;
            Ok(Box::new(reader) as Box<dyn Reader>)
        })
    }

    fn size(&self, key: Key) -> Fut<'_, Option<u64>> {
        let root = self.root.clone();
        Box::pin(async move {
            let (folders, name) = split(&key)?;
            self.jobs.run(move || size_of(&root, &folders, &name)).await
        })
    }

    fn stat(&self, key: Key) -> Fut<'_, Option<Stat>> {
        let root = self.root.clone();
        Box::pin(async move {
            let (folders, name) = split(&key)?;
            self.jobs.run(move || stat_of(&root, &folders, &name)).await
        })
    }

    fn delete(&self, key: Key) -> Fut<'_, ()> {
        let root = self.root.clone();
        Box::pin(async move {
            let (folders, name) = split(&key)?;
            self.jobs.run(move || remove_file(&root, &folders, &name)).await
        })
    }

    fn list(&self, folder: Key, limit: usize) -> Fut<'_, Vec<(Key, u64)>> {
        let root = self.root.clone();
        Box::pin(async move { self.jobs.run(move || list::files(&root, &folder, limit)).await })
    }
}

/// The folders (tenant first) and the file name of a key, owned for a job.
fn split(key: &Key) -> Result<(Vec<String>, String), Error> {
    let mut levels: Vec<String> = key.levels().map(str::to_owned).collect();
    let name = levels.pop().ok_or_else(|| invalid("the file path is empty"))?;
    Ok((levels, name))
}

fn refs(folders: &[String]) -> Vec<&str> {
    folders.iter().map(String::as_str).collect()
}

fn start(root: &std::path::Path, folders: &[String], name: &str, jobs: Jobs) -> Result<LocalUpload, Error> {
    let temp = format!(".upload-{}", random_hex()?);
    let mut tries = 0;
    let (dir, file): (Dir, _) = loop {
        let made = dirs::folder(root, &refs(folders), true).and_then(|dir| {
            let dir = dir.ok_or_else(no_file)?;
            let file = dirs::create_new(&dir, &temp)?;
            Ok((dir, file))
        });
        match made {
            Ok(made) => break made,
            // A delete removed an emptied folder between two steps.
            Err(_) if tries < 3 => tries += 1,
            Err(error) => return Err(error),
        }
    };
    Ok(LocalUpload { dir, name: name.to_owned(), temp, file: Some(Arc::new(file)), jobs })
}

fn open_read(root: &std::path::Path, folders: &[String], name: &str, range: Range, jobs: Jobs) -> Result<LocalReader, Error> {
    let dir = dirs::folder(root, &refs(folders), false)?.ok_or_else(no_file)?;
    let file = dirs::open_file(&dir, name)?.ok_or_else(no_file)?;
    let stat = rustix::fs::fstat(&file).map_err(disk)?;
    let size = u64::try_from(stat.st_size).unwrap_or(0);
    let (offset, left) = range::slice(range, size)?;
    Ok(LocalReader { file: Arc::new(file), size, offset, left, jobs })
}

fn size_of(root: &std::path::Path, folders: &[String], name: &str) -> Result<Option<u64>, Error> {
    let Some(dir) = dirs::folder(root, &refs(folders), false)? else {
        return Ok(None);
    };
    dirs::file_size(&dir, name)
}

fn stat_of(root: &std::path::Path, folders: &[String], name: &str) -> Result<Option<Stat>, Error> {
    let Some(dir) = dirs::folder(root, &refs(folders), false)? else {
        return Ok(None);
    };
    dirs::file_stat(&dir, name)
}

fn remove_file(root: &std::path::Path, folders: &[String], name: &str) -> Result<(), Error> {
    let dir = dirs::folder(root, &refs(folders), false)?.ok_or_else(no_file)?;
    if !dirs::remove(&dir, name)? {
        return Err(no_file());
    }
    dirs::prune(root, &refs(folders));
    Ok(())
}

/// Twelve random bytes in hex: a name no other upload has.
fn random_hex() -> Result<String, Error> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|_| failed("the system has no random numbers"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
