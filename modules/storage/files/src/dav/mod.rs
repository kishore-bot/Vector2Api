//! `files.dav/1`: WebDAV class 1 and 2 (RFC 4918) over storage, as 1.0.0 had it.
//! Folders are virtual: a folder is there while a file is in it.

mod case;
mod condition;
mod locks;
mod path;
mod read;
mod service;
mod usage;
mod write;
mod xml;

use v2_sdk::Error;

use crate::body::Body as Incoming;
use crate::caller::Caller;
use crate::settings::Config;
use crate::slots::Slots;
use crate::store::Files;

pub(crate) use locks::Locks;
pub(crate) use service::http;

/// The methods of a WebDAV client.
const ALLOW: &str = "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, MOVE, COPY, LOCK, UNLOCK";

/// PUTs that one tenant sends at the same moment.
const SENDING: usize = 16;

/// What one instance keeps for WebDAV.
pub(crate) struct Dav {
    pub(crate) locks: Locks,
    pub(crate) usage: usage::Usage,
    /// What uploads add now.
    pub(crate) flying: usage::Flying,
    /// Bodies that one tenant sends now.
    pub(crate) sending: Slots,
    /// One check of a quota at a time for tenants of one stripe.
    pub(crate) writing: [tokio::sync::Mutex<()>; 16],
}

impl Dav {
    pub(crate) fn new() -> Self {
        Self { locks: Locks::default(), usage: Default::default(), flying: Default::default(), sending: Slots::new(SENDING), writing: Default::default() }
    }
}

/// One request. Header names are lower case.
#[derive(Debug, Default)]
pub(crate) struct Request {
    pub method: String,
    /// The path below the WebDAV folder, decoded by the engine; "" is the folder.
    pub rest: String,
    pub depth: Option<String>,
    pub destination: Option<String>,
    pub overwrite: Option<String>,
    pub if_header: Option<String>,
    pub lock_token: Option<String>,
    pub timeout: Option<String>,
    pub range: Option<String>,
    pub host: Option<String>,
    /// The body of every method but PUT, which reads it in pieces.
    pub body: Vec<u8>,
    /// The number of the body of a PUT.
    pub pieces: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Body {
    None,
    Bytes(Vec<u8>),
    /// A big file, or a part of it: the service opens its flow.
    Stream(String, Option<(u64, u64)>),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub status: i64,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Answer {
    pub(crate) fn new(status: i64) -> Self {
        Self { status, headers: Vec::new(), body: Body::None }
    }

    pub(crate) fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// A refusal with a line of text.
    pub(crate) fn text(status: i64, message: &str) -> Self {
        let mut answer = Self::new(status).header("content-type", "text/plain; charset=utf-8");
        answer.body = Body::Bytes(format!("{message}\n").into_bytes());
        answer
    }

    pub(crate) fn not_allowed(message: &str) -> Self {
        Self::text(405, message).header("allow", ALLOW)
    }

    pub(crate) fn xml(status: i64, body: String) -> Self {
        let mut answer = Self::new(status).header("content-type", "application/xml; charset=\"utf-8\"");
        answer.body = Body::Bytes(body.into_bytes());
        answer
    }
}

/// Runs one WebDAV request. `now` is in seconds, for the locks.
pub(crate) async fn serve(
    files: &impl Files,
    config: &Config,
    dav: &Dav,
    who: &Caller,
    request: Request,
    body: &mut impl Incoming,
    now: u64,
) -> Result<Answer, Error> {
    let reading = matches!(&*request.method, "OPTIONS" | "GET" | "HEAD" | "PROPFIND");
    if !reading && !matches!(&*request.method, "PUT" | "DELETE" | "MKCOL" | "MOVE" | "COPY" | "PROPPATCH" | "LOCK" | "UNLOCK")
    {
        return Ok(Answer::not_allowed("this method is not supported"));
    }
    who.needs(if reading { &config.read } else { &config.write })?;
    let key = path::checked(&request.rest)?;
    // A removal changes the sum in a way that is not tracked.
    if matches!(&*request.method, "DELETE" | "MOVE" | "COPY") {
        dav.usage.forget(&who.tenant);
    }
    if request.method == "OPTIONS" {
        return Ok(Answer::new(200).header("dav", "1, 2").header("allow", ALLOW).header("ms-author-via", "DAV"));
    }
    if let Some(header) = request.if_header.as_deref() {
        let about = condition::About {
            tenant: &who.tenant,
            key: &key,
            destination: request.destination.as_deref(),
            prefix: config.prefix(),
            host: request.host.as_deref(),
        };
        if !condition::holds(&dav.locks, header, &about, now) {
            return Ok(Answer::text(412, "the condition of the If header is not true"));
        }
    }
    if !reading && !matches!(&*request.method, "LOCK" | "UNLOCK") && locked(config, dav, who, &request, &key, now)? {
        return Ok(Answer::text(423, "this resource is locked. Send its lock token in the If header"));
    }
    match &*request.method {
        "GET" | "HEAD" => read::get(files, config, who, &request, &key).await,
        "PROPFIND" => read::propfind(files, config, who, &request, &key).await,
        // No property of a client is kept.
        "PROPPATCH" => Ok(Answer::text(403, "properties cannot be changed")),
        "PUT" => write::put(files, config, dav, who, body, (&key, request.if_header.as_deref()), now).await,
        "DELETE" => write::delete(files, who, &key).await,
        "MKCOL" => write::mkcol(files, who, &request, &key).await,
        "LOCK" => Ok(locks::lock(&dav.locks, &who.tenant, &request, &key, now)),
        "UNLOCK" => Ok(locks::unlock(&dav.locks, &who.tenant, &request, &key, now)),
        _ => write::copy_or_move(files, config, dav, who, &request, &key, now).await,
    }
}

/// Whether a write must wait for a lock. DELETE and MOVE take the source away, so
/// a lock below it counts; COPY and MOVE replace the destination, so its locks
/// count too.
fn locked(config: &Config, dav: &Dav, who: &Caller, request: &Request, key: &str, now: u64) -> Result<bool, Error> {
    let header = request.if_header.as_deref();
    let tree = matches!(&*request.method, "DELETE" | "MOVE");
    if dav.locks.blocks(&who.tenant, key, header, now, tree) {
        return Ok(true);
    }
    if !matches!(&*request.method, "COPY" | "MOVE") {
        return Ok(false);
    }
    let Some(target) = request.destination.as_deref() else { return Ok(false) };
    let target = path::key_of(config.prefix(), target, request.host.as_deref())?;
    Ok(dav.locks.blocks(&who.tenant, &target, header, now, true))
}
