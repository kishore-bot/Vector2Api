//! Fills the fields of a form from its parts, under the limits and the rules of
//! the class. A file over 256 KiB, and every file once a request holds 1 MiB,
//! goes into a file of the temporary folder that has no name any more: it is
//! gone when the request is, however that ends.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::Arc;

use http::StatusCode;
use tokio::task::spawn_blocking;
use v2_core::error::{error_response, invalid};
use v2_core::{Error, Response};
use v2_router::Param;
use v2_schema::{Data, Fault, MAX_PROBLEMS, Place, Problem, Type, Value, arrange};

use super::multipart::Head;
use super::sniff::{ENOUGH, sniff};
use super::{Holds, Layout};

/// A file up to this size stays in memory.
const SMALL: usize = 256 * 1024;
/// All the files of one request that stay in memory.
const MEMORY: usize = 1024 * 1024;
/// The most parts of one body.
const MOST_PARTS: usize = 1000;
/// The bytes of a file written at once.
const WRITE: usize = 64 * 1024;

pub(crate) enum Body {
    Memory(bytes::Bytes),
    Disk(Arc<File>),
}

pub(crate) struct Received {
    pub body: Body,
    pub size: usize,
    pub filename: String,
    pub claimed: String,
    pub sniffed: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct Got {
    pub values: Vec<Value>,
    pub files: Vec<Received>,
    sent: usize,
}

/// The checked form, in the order of the fields.
pub(crate) struct Filled(pub Vec<Got>);

enum Part {
    /// Discarded: its problem is known.
    Skip,
    Text { at: usize, bytes: Vec<u8> },
    File { at: usize, head: Head, memory: Vec<u8>, disk: Option<Arc<File>>, size: usize },
}

pub(super) struct Collector {
    layout: Arc<Layout>,
    /// The most bytes of all values that are not files, and of a file without
    /// `MaxSize`.
    limit: usize,
    got: Vec<Got>,
    problems: Vec<Problem>,
    part: Part,
    parts: usize,
    text: usize,
    memory: usize,
}

fn too_large(message: &str) -> Response {
    error_response(StatusCode::PAYLOAD_TOO_LARGE, "E_TOO_LARGE", message, &[])
}

impl Collector {
    pub(super) fn new(layout: Arc<Layout>, limit: usize) -> Self {
        let got = layout.slots.iter().map(|_| Got::default()).collect();
        Self { layout, limit, got, problems: Vec::new(), part: Part::Skip, parts: 0, text: 0, memory: 0 }
    }

    fn problem(&mut self, field: &str, fault: Fault) {
        if self.problems.len() < MAX_PROBLEMS {
            let field: String = field.chars().take(64).collect();
            self.problems.push(Problem::new(Place::Form, field, fault));
        }
    }

    fn count(&mut self) -> Result<(), Response> {
        self.parts += 1;
        match self.parts <= MOST_PARTS {
            true => Ok(()),
            false => Err(too_large("the form has more than 1000 parts")),
        }
    }

    /// The place of a field that the request sends once more.
    fn field(&mut self, name: &str) -> Option<usize> {
        let layout = self.layout.clone();
        let Some(at) = layout.slots.iter().position(|slot| *slot.name == *name) else {
            self.problem(name, Fault::new("unknown", "is not a field of this form"));
            return None;
        };
        self.got[at].sent += 1;
        let sent = self.got[at].sent;
        let (most, many) = match &layout.slots[at].holds {
            Holds::One(_) => (1, false),
            Holds::Many { max, .. } => (*max, true),
            Holds::Files { max, many, .. } => (*max, *many),
        };
        if sent > most {
            // Said once, however often it comes.
            if sent == most + 1 {
                let fault = match many {
                    true => Fault::with("max_items", most, format!("must have at most {most} items")),
                    false => Fault::new("duplicate", "was sent twice"),
                };
                self.problem(name, fault);
            }
            return None;
        }
        Some(at)
    }

    /// One value that is no file, decoded.
    pub(super) fn value(&mut self, name: &str, text: &str) -> Result<(), Response> {
        self.count()?;
        if let Some(at) = self.field(name) {
            self.parse(at, text);
        }
        Ok(())
    }

    fn parse(&mut self, at: usize, text: &str) {
        let layout = self.layout.clone();
        let slot = &layout.slots[at];
        let ty = match &slot.holds {
            Holds::One(ty) => ty,
            Holds::Many { item, .. } => item,
            Holds::Files { .. } => {
                let fault = Fault::new("type", "is a file. Send it as one, in multipart/form-data");
                return self.problem(&slot.name, fault);
            }
        };
        match Param::new(&slot.name, ty.clone()).parse(Place::Form, text) {
            Ok(value) => self.got[at].values.push(value),
            Err(problem) if self.problems.len() < MAX_PROBLEMS => self.problems.push(problem),
            Err(_) => {}
        }
    }

    /// The values of a `set[T]` in their order; one that is there twice is refused.
    fn in_order(&mut self, at: usize, item: &Type, name: &str) {
        let mut all: Vec<Data> = std::mem::take(&mut self.got[at].values).into_iter().map(Data::Value).collect();
        for place in arrange(item, &mut all) {
            self.problem(&format!("{name}[{place}]"), Fault::new("duplicate", "is given twice"));
        }
        let values = all.into_iter().filter_map(|one| match one {
            Data::Value(value) => Some(value),
            _ => None,
        });
        self.got[at].values = values.collect();
    }

    pub(super) fn start(&mut self, head: Head) -> Result<(), Response> {
        self.count()?;
        self.part = Part::Skip;
        let Some(at) = self.field(&head.name) else { return Ok(()) };
        let file = matches!(self.layout.slots[at].holds, Holds::Files { .. });
        self.part = match (file, &head.filename) {
            (true, Some(_)) => Part::File { at, head, memory: Vec::new(), disk: None, size: 0 },
            (true, None) => {
                self.problem(&head.name, Fault::new("type", "is a file. Send it with a file name"));
                Part::Skip
            }
            (false, Some(_)) => {
                self.problem(&head.name, Fault::new("type", "is not a file"));
                Part::Skip
            }
            (false, None) => Part::Text { at, bytes: Vec::new() },
        };
        Ok(())
    }

    pub(super) async fn data(&mut self, piece: Vec<u8>) -> Result<(), Response> {
        let layout = self.layout.clone();
        match &mut self.part {
            Part::Skip => {}
            Part::Text { bytes, .. } => {
                self.text += piece.len();
                if self.text > self.limit {
                    return Err(too_large("the values of the form that are not files are too large"));
                }
                bytes.extend_from_slice(&piece);
            }
            Part::File { at, memory, disk, size, .. } => {
                let slot = &layout.slots[*at];
                let Holds::Files { size: most, .. } = &slot.holds else { return Ok(()) };
                let most = most.unwrap_or(self.limit);
                *size += piece.len();
                if *size > most {
                    self.memory -= if disk.is_none() { memory.len() } else { 0 };
                    let fault = Fault::with("max_bytes", most, format!("must have at most {most} bytes"));
                    self.part = Part::Skip;
                    self.problem(&slot.name, fault);
                    return Ok(());
                }
                if disk.is_none() {
                    self.memory += piece.len();
                }
                memory.extend_from_slice(&piece);
                if disk.is_none() && (memory.len() > SMALL || self.memory > MEMORY) {
                    *disk = Some(Arc::new(off_thread(temporary).await?));
                    self.memory -= memory.len();
                }
                if let Some(file) = disk
                    && memory.len() >= WRITE
                {
                    let (file, bytes) = (file.clone(), std::mem::take(memory));
                    off_thread(move || (&*file).write_all(&bytes)).await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn end(&mut self) -> Result<(), Response> {
        match std::mem::replace(&mut self.part, Part::Skip) {
            Part::Skip => {}
            Part::Text { at, bytes } => match std::str::from_utf8(&bytes) {
                Ok(text) => self.parse(at, text),
                Err(_) => {
                    let name = self.layout.slots[at].name.clone();
                    self.problem(&name, Fault::new("type", "is not UTF-8 text"));
                }
            },
            Part::File { at, head, mut memory, disk, size } => {
                let filename = head.filename.unwrap_or_default();
                // A file input of a browser with nothing chosen: not sent.
                if filename.is_empty() && size == 0 {
                    self.got[at].sent -= 1;
                    return Ok(());
                }
                let start = match &disk {
                    None => memory.iter().take(ENOUGH).copied().collect(),
                    Some(file) => {
                        if !memory.is_empty() {
                            let (file, bytes) = (file.clone(), std::mem::take(&mut memory));
                            off_thread(move || (&*file).write_all(&bytes)).await?;
                        }
                        let file = file.clone();
                        off_thread(move || first_bytes(&file)).await?
                    }
                };
                let sniffed = sniff(&start);
                let slot = &self.layout.slots[at];
                if let Holds::Files { kinds, .. } = &slot.holds
                    && !kinds.is_empty()
                    && !sniffed.is_some_and(|found| kinds.contains(&found))
                {
                    let (name, kinds) = (slot.name.clone(), kinds.join(", "));
                    self.problem(&name, Fault::new("type", format!("is not a file of {kinds}")));
                    return Ok(());
                }
                let body = match disk {
                    Some(file) => Body::Disk(file),
                    None => Body::Memory(memory.into()),
                };
                let claimed = head.content_type.unwrap_or_default();
                self.got[at].files.push(Received { body, size, filename, claimed, sniffed });
            }
        }
        Ok(())
    }

    /// What is missing, and the whole list of what is wrong.
    pub(super) fn finish(mut self) -> Result<Filled, Response> {
        let layout = self.layout.clone();
        for (at, slot) in layout.slots.iter().enumerate() {
            if let Holds::Many { item, set: Some(_), .. } = &slot.holds {
                self.in_order(at, item, &slot.name);
            }
            let optional = slot.has_default || slot.nullable;
            let found = self.got[at].values.len() + self.got[at].files.len();
            let least = match &slot.holds {
                Holds::One(_) => 1,
                Holds::Many { min, .. } | Holds::Files { min, .. } => *min,
            };
            if self.got[at].sent == 0 {
                if !optional {
                    self.problem(&slot.name, Fault::new("required", "is required"));
                }
            } else if found < least && self.got[at].sent == found {
                self.problem(&slot.name, Fault::with("min_items", least, format!("must have at least {least} items")));
            }
        }
        match self.problems.is_empty() {
            true => Ok(Filled(self.got)),
            false => Err(invalid(&self.problems)),
        }
    }
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, Response> {
    match spawn_blocking(work).await {
        Ok(Ok(found)) => Ok(found),
        failed => {
            let why = match failed {
                Ok(Err(error)) => error.to_string(),
                _ => "the task failed".to_owned(),
            };
            v2_loader::write_log(v2_abi::level::ERROR, &format!("a file of a form could not be kept: {why}"));
            Err(Error::Internal.into())
        }
    }
}

/// A file of this user only, whose name is removed at once.
fn temporary() -> std::io::Result<File> {
    use ring::rand::{SecureRandom, SystemRandom};

    let mut random = [0u8; 16];
    SystemRandom::new().fill(&mut random).map_err(|_| std::io::Error::other("no random bytes"))?;
    let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = std::env::temp_dir().join(format!("v2-form-{name}"));
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

#[cfg(unix)]
fn first_bytes(file: &File) -> std::io::Result<Vec<u8>> {
    let mut start = vec![0; ENOUGH];
    let read = std::os::unix::fs::FileExt::read_at(file, &mut start, 0)?;
    start.truncate(read);
    Ok(start)
}

#[cfg(not(unix))]
fn first_bytes(mut file: &File) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};

    let mut start = vec![0; ENOUGH];
    let end = file.stream_position()?;
    file.seek(SeekFrom::Start(0))?;
    let read = file.read(&mut start)?;
    file.seek(SeekFrom::Start(end))?;
    start.truncate(read);
    Ok(start)
}
