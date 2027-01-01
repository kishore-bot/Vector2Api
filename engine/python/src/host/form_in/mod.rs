//! A route whose body is a form. The network side reads it while it comes, checks
//! it, and only then asks Python: a request that does not fit never gets there.

mod collect;
mod multipart;
mod queue;
mod save;
mod sniff;
mod urlencoded;

use std::sync::Arc;

use bytes::Bytes;
use http::header::CONTENT_TYPE;
use http::{HeaderMap, StatusCode};
use v2_core::Response;
use v2_core::error::error_response;
use v2_runtime::{BodyFault, BodyPieces, Call, Languages, Reply};
use v2_schema::Type;

pub(crate) use collect::{Body, Filled, Received};
pub(crate) use save::{UploadBody, upload_save};
pub(crate) use sniff::SNIFFED;

use super::verified;
use crate::bridge::inbox::{Inbox, submit};
use collect::Collector;

pub(crate) enum Holds {
    One(Type),
    /// `set`: a `set[T]`, and whether it is a `frozenset`.
    Many { item: Type, min: usize, max: usize, set: Option<bool> },
    /// `size`: `MaxSize`, else `[limits] max_body_bytes`.
    Files { size: Option<usize>, kinds: Vec<&'static str>, many: bool, min: usize, max: usize },
}

pub(crate) struct FormSlot {
    pub name: Arc<str>,
    pub holds: Holds,
    pub has_default: bool,
    pub nullable: bool,
}

pub(crate) struct Layout {
    pub slots: Vec<FormSlot>,
}

impl Layout {
    /// The most bytes of a whole request, with `limit` for what is no file.
    pub(super) fn most(&self, limit: usize) -> usize {
        let files = self.slots.iter().filter_map(|slot| match &slot.holds {
            Holds::Files { size, max, .. } => Some(size.unwrap_or(limit).saturating_mul(*max)),
            _ => None,
        });
        files.fold(limit, usize::saturating_add)
    }
}

enum Kind {
    Urlencoded,
    Multipart(String),
}

fn not_a_form(message: &str) -> Response {
    error_response(StatusCode::UNSUPPORTED_MEDIA_TYPE, "E_MEDIA_TYPE", message, &[])
}

fn bad(message: &str) -> Response {
    error_response(StatusCode::BAD_REQUEST, "E_BAD_REQUEST", message, &[])
}

fn kind(headers: &HeaderMap) -> Result<Kind, Response> {
    let wanted = "send the form as application/x-www-form-urlencoded or multipart/form-data";
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else { return Err(not_a_form(wanted)) };
    let value = value.to_str().map_err(|_| not_a_form(wanted))?;
    let media = value.split(';').next().unwrap_or_default().trim();
    if media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        Ok(Kind::Urlencoded)
    } else if media.eq_ignore_ascii_case("multipart/form-data") {
        let found = multipart::boundary(value).ok_or_else(|| bad("the Content-Type needs a boundary"))?;
        Ok(Kind::Multipart(found.to_owned()))
    } else {
        Err(not_a_form(wanted))
    }
}

/// What a route with a form is made of.
pub(crate) struct Takes {
    pub inbox: Arc<Inbox>,
    pub number: usize,
    pub layout: Arc<Layout>,
    /// `[limits] max_body_bytes`.
    pub limit: usize,
    /// `@on_error(Invalid)` words the refusals of this route.
    pub answered: bool,
    pub languages: Option<Arc<Languages>>,
}

/// The operation of the route.
pub(crate) fn operation(takes: Takes) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    let takes = Arc::new(takes);
    move |mut call, _| {
        let pieces = call.request.as_mut().and_then(|request| {
            let kind = kind(&request.headers);
            request.pieces.take().map(|pieces| (kind, pieces))
        });
        // A module call has no request to read.
        let Some((kind, pieces)) = pieces else {
            return Reply::Now(not_a_form("this route takes a form, which only an HTTP client can send"));
        };
        let kind = match kind {
            Ok(kind) => kind,
            Err(refusal) => return Reply::Now(refusal),
        };
        let takes = takes.clone();
        let arrived = call.body_arrived.take();
        Reply::Later(Box::pin(async move {
            let filled = read(kind, pieces, &takes).await;
            // `read` is done only after the last piece: the clock of `adaptive=` starts here.
            if let (Ok(_), Some(arrived)) = (&filled, &arrived) {
                arrived.arrived();
            }
            let next = match filled {
                Ok(filled) => {
                    let form = Some(Box::new(filled));
                    submit(&takes.inbox, takes.number, takes.languages.as_ref(), call, Bytes::new(), form, None)
                }
                Err(refusal) if takes.answered && refusal.status == StatusCode::UNPROCESSABLE_ENTITY => {
                    takes.inbox.refused(takes.number, verified(call.identity.take(), call.access.take()), refusal)
                }
                Err(refusal) => Reply::Now(refusal),
            };
            match next {
                Reply::Now(response) => response,
                Reply::Later(work) => work.await,
            }
        }))
    }
}

/// The next piece. A fault is answered by the transport, so its text does not
/// matter.
async fn piece(pieces: &BodyPieces) -> Result<Option<Bytes>, Response> {
    pieces.next().await.map_err(|fault: BodyFault| match fault {
        BodyFault::TooLarge => v2_core::Error::BodyTooLarge.into(),
        _ => bad("the body did not arrive"),
    })
}

async fn read(kind: Kind, pieces: BodyPieces, takes: &Takes) -> Result<Filled, Response> {
    let mut found = Collector::new(takes.layout.clone(), takes.limit);
    match kind {
        Kind::Urlencoded => {
            let mut body = Vec::new();
            while let Some(more) = piece(&pieces).await? {
                if body.len() + more.len() > takes.limit {
                    return Err(v2_core::Error::BodyTooLarge.into());
                }
                body.extend_from_slice(&more);
            }
            let pairs = urlencoded::pairs(&body)
                .ok_or_else(|| bad("the form is not written as name=value&name=value in UTF-8"))?;
            for (name, value) in pairs {
                found.value(&name, &value)?;
            }
        }
        Kind::Multipart(boundary) => {
            let mut parser = multipart::Parser::new(&boundary);
            let wrong = |error: multipart::Bad| bad(&format!("the multipart body {}", error.0));
            while let Some(more) = piece(&pieces).await? {
                parser.push(&more);
                while let Some(event) = parser.next().map_err(wrong)? {
                    match event {
                        multipart::Event::Part(head) => found.start(head)?,
                        multipart::Event::Data(data) => found.data(data).await?,
                        multipart::Event::End => found.end().await?,
                    }
                }
            }
            if !parser.complete() {
                return Err(bad("the multipart body ends in the middle"));
            }
        }
    }
    found.finish()
}
