//! A `Download`: a file of `Storage`. The network side asks the storage module
//! for it with the caller of the request, so the module decides about the right
//! as for `storage.get`, before the first byte. The pieces are a flow of the
//! module, asked for only while the client takes them.

use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use pyo3::exceptions::PyRuntimeError;
use pyo3::intern;
use pyo3::prelude::*;
use v2_abi::{Cell, Value};
use v2_core::{Broken, Error, Parts, Response};
use v2_loader::{Block, CallError, FlowReader, Holder, Set, into_result};
use v2_security::Verified;

use super::file::{self, FileAsk, Head, Shown};
use crate::host::{modules, refusal, with_asker_args};

/// The most items taken in one ask.
const BLOCK: usize = 8;

pub(crate) struct DownloadOut {
    set: Arc<Set>,
    stat: u32,
    open: u32,
    entry: String,
    path: String,
    shown: Shown,
    who: Option<Verified>,
}

/// The handle of the caller, for the module. It ends when this is dropped, or
/// goes to the flow, which ends it.
struct Handle(Option<u64>);

impl Handle {
    fn of(who: Option<&Verified>) -> Result<Self, ()> {
        let Some(who) = who else { return Ok(Self(None)) };
        let holder = Holder { who: who.clone(), depth: 0, until: None };
        v2_loader::open_handle(holder).map(|handle| Self(Some(handle))).ok_or(())
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            v2_loader::close_handle(handle);
        }
    }
}

impl DownloadOut {
    pub(super) fn read(value: &Bound<'_, PyAny>, who: Option<&Verified>) -> PyResult<Self> {
        let py = value.py();
        let path: String = value.getattr(intern!(py, "ref"))?.getattr(intern!(py, "path"))?.extract()?;
        let name: Option<String> = value.getattr(intern!(py, "name"))?.extract()?;
        let inline: bool = value.getattr(intern!(py, "inline"))?.extract()?;
        let storage = value.getattr(intern!(py, "storage"))?;
        let entry: String = match storage.is_none() {
            true => String::new(),
            false => storage.getattr(intern!(py, "_entry"))?.extract()?,
        };
        let set = modules::current()?;
        let target = |service: &str| {
            let target = modules::target(&set, service, &entry)?;
            modules::not_private(&set, target, service)?;
            PyResult::Ok(target)
        };
        let (stat, open) = (target("storage.stat/1")?, target("storage.open/1")?);
        let shown = Shown::new(name.as_deref().unwrap_or(&path), inline);
        Ok(Self { set, stat, open, entry, path, shown, who: who.cloned() })
    }

    /// The answer to the request that `ask` describes.
    pub(crate) async fn serve(self: Box<Self>, ask: Box<FileAsk>) -> Response {
        let Ok(mut handle) = Handle::of(self.who.as_ref()) else {
            return Error::Busy.into();
        };
        let (size, tag) = match self.stat(handle.0).await {
            Ok(Some(found)) => found,
            Ok(None) => return Error::NotFound.into(),
            Err(response) => return response,
        };
        let (response, start, length) = match file::head(&ask, &self.shown, size, tag) {
            Head::Done(response) => return response,
            Head::Body(response, start, length) => (response, start, length),
        };
        // An empty range cannot be opened, and there is nothing to read.
        if ask.is_head() || length == 0 {
            return response;
        }
        let reader = match self.open(handle.0, start, start + length) {
            Ok(mut reader) => {
                if let Some(handle) = handle.0.take() {
                    reader.hold_handle(handle);
                }
                // A client that takes slowly is not an idle reader.
                reader.set_live(true);
                reader
            }
            Err(response) => return response,
        };
        send(response, reader, length).await
    }

    fn args<R>(&self, handle: Option<u64>, rest: &[Cell<'_>], call: impl FnOnce(&Cell<'_>) -> R) -> Result<R, Response> {
        let who = self.who.as_ref().zip(handle);
        let permissions: Vec<&str> = who.map_or_else(Vec::new, |(who, _)| who.permissions().collect());
        let asker = who.map(|(who, handle)| (handle, who.tenant(), who.user(), &permissions[..], who.limited()));
        with_asker_args(&self.entry, asker, rest, call).map_err(|()| Error::Internal.into())
    }

    /// The size and the mark of the file. None: there is no such file.
    async fn stat(&self, handle: Option<u64>) -> Result<Option<(u64, Option<String>)>, Response> {
        let path = Cell::text(&self.path).map_err(|_| Response::from(Error::NotFound))?;
        let asked = self.args(handle, &[path], |cell| self.set.call(self.stat, cell))?;
        let answer = asked.await.and_then(into_result).map_err(|error| refusal(&error))?;
        let found = match answer.cell() {
            Value::Null => return Ok(None),
            Value::List([size, _, tag]) => match (size.get(), tag.get()) {
                (Value::Int(size), tag) => u64::try_from(size).ok().map(|size| {
                    let tag = match tag {
                        Value::Text(tag) => Some(tag.to_owned()),
                        _ => None,
                    };
                    (size, tag)
                }),
                _ => None,
            },
            _ => None,
        };
        found.map(Some).ok_or_else(|| Error::Internal.into())
    }

    fn open(&self, handle: Option<u64>, start: u64, end: u64) -> Result<FlowReader, Response> {
        let number = |value: u64| i64::try_from(value).map(Cell::int).map_err(|_| Response::from(Error::Internal));
        let path = Cell::text(&self.path).map_err(|_| Response::from(Error::NotFound))?;
        let rest = [path, number(start)?, number(end)?];
        let tenant = self.who.as_ref().map(Verified::tenant);
        let opened = self.args(handle, &rest, |cell| self.set.open_flow(self.open, cell, tenant))?;
        opened.map_err(|error| refusal(&error))
    }
}

type Got = Result<Option<Block>, CallError>;

/// `head` with exactly `length` bytes of the flow. A failure before the first
/// piece keeps its status; a file that became shorter breaks the body off.
async fn send(head: Response, mut reader: FlowReader, length: u64) -> Response {
    let first = poll_fn(|cx| reader.poll_block(cx, BLOCK)).await;
    if let Err(error) = &first {
        return refusal(error);
    }
    let mut body = Body { reader, first: Some(first), left: length, unsent: false, failed: false };
    head.parts(Parts::new(Bytes::new(), move |cx| body.poll(cx)))
}

struct Body {
    reader: FlowReader,
    first: Option<Got>,
    /// Bytes still to send.
    left: u64,
    /// The last part may not be on the wire yet.
    unsent: bool,
    failed: bool,
}

impl Body {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, Broken>>> {
        while !self.failed {
            let got = match self.first.take() {
                Some(got) => got,
                None => match self.reader.poll_block(cx, BLOCK) {
                    Poll::Ready(got) => got,
                    Poll::Pending => return Poll::Pending,
                },
            };
            match got {
                Ok(None) if self.left == 0 => return Poll::Ready(None),
                Ok(None) => self.failed = true,
                Ok(Some(block)) => {
                    let mut out = Vec::new();
                    for item in block.items() {
                        match item.get() {
                            Value::Bytes(bytes) => out.extend_from_slice(bytes),
                            _ => self.failed = true,
                        }
                    }
                    // Never more than the answer said it has.
                    out.truncate(usize::try_from(self.left).unwrap_or(usize::MAX));
                    self.left -= out.len() as u64;
                    if !out.is_empty() {
                        self.unsent = true;
                        return Poll::Ready(Some(Ok(out.into())));
                    }
                }
                Err(error) => {
                    self.failed = true;
                    v2_loader::write_log(v2_abi::level::ERROR, &format!("a Download broke off: {error}"));
                }
            }
        }
        // An error throws away what the connection still holds, so one pause first.
        if std::mem::take(&mut self.unsent) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(Some(Err(Broken)))
    }
}

/// Only a start check: a route that returns a Download needs a storage module.
pub(crate) fn needs_storage(name: &str) -> PyErr {
    PyRuntimeError::new_err(format!(
        "{name} returns a Download, which needs a storage module. Add one to [modules] use, such as \"local\"."
    ))
}
