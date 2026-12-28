//! From a checked request to the queue for Python, and back to its answer.

use std::sync::Arc;
use bytes::Bytes;
use http::HeaderValue;
use tokio::sync::oneshot;
use v2_core::{Error, Response};
use v2_core::error::REQUEST_ID;
use v2_core::request_id::RequestId;
use v2_runtime::{Call, Languages, Reply, RawRequest};
use v2_security::Verified;
use super::super::pipe;
use crate::flows::self;
use crate::host::{FileAsk, Filled, Sent, refusal};
use super::{Inbox, Ticket, Message, Answer, Refusal};

impl Inbox {
    /// Asks Python for the answer to a request that the engine refused. A full
    /// queue sends the refusal as it is.
    pub(crate) fn refused(&self, handler: usize, who: Option<Verified>, response: Response) -> Reply {
        if self.lock().len() >= self.capacity {
            return Reply::Now(response);
        }
        let (reply, answer) = oneshot::channel();
        let request = Arc::new(RequestId::default());
        let refusal = Refusal { handler, who, response, reply, request: request.clone() };
        self.push(Message::Refused(Box::new(refusal)));
        Reply::Later(Box::pin(async move {
            match answer.await {
                Ok(Answer::Full(mut response)) => {
                    name(&request, &mut response);
                    response
                }
                _ => Error::Internal.into(),
            }
        }))
    }
}

/// `X-Request-Id` on the answer of a request whose lines in the log have an id.
fn name(request: &RequestId, response: &mut Response) {
    if let Some(id) = request.made()
        && !response.headers.iter().any(|(name, _)| *name == REQUEST_ID)
        && let Ok(value) = HeaderValue::from_str(id)
    {
        response.headers.push((REQUEST_ID, value));
    }
}

/// The operation behind a Python route.
pub(crate) fn operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    localized_operation(inbox, handler, None)
}

/// The operation behind a Python route that may take its language.
pub(crate) fn localized_operation(
    inbox: Arc<Inbox>,
    handler: usize,
    languages: Option<Arc<Languages>>,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |call, body| submit(&inbox, handler, languages.as_ref(), call, body, None, None)
}

/// The operation behind a `@raw` route: the handler gets the request as it came.
pub(crate) fn raw_operation(
    inbox: Arc<Inbox>,
    handler: usize,
) -> impl Fn(Call, Bytes) -> Reply + Send + Sync + 'static {
    move |mut call, body| {
        let request = call.request.take();
        submit(&inbox, handler, None, call, body, None, request)
    }
}

/// Puts a checked request into the queue for Python, and waits for its answer.
pub(crate) fn submit(
    inbox: &Arc<Inbox>,
    handler: usize,
    languages: Option<&Arc<Languages>>,
    call: Call,
    body: Bytes,
    form: Option<Box<Filled>>,
    raw: Option<Box<RawRequest>>,
) -> Reply {
    let once = call.key.as_ref().map(|key| Sent::of(key, &body));
    let spoken = languages.map(|languages| {
        let language = call.request.as_deref().map_or(0, |request| languages.chosen(&request.headers));
        (languages.clone(), language)
    });
    let tag = spoken.as_ref().map(|(languages, language)| languages.tag(*language));
    // Only a route with a File asks for its headers.
    let file_ask = call.request.as_deref().and_then(FileAsk::of);
    let Some((id, answer, request)) = inbox.call(handler, call, once, tag, form, raw) else {
        return Reply::Now(Error::Busy.into());
    };
    let mut ticket = Ticket {
        inbox: inbox.clone(),
        id,
        answered: false,
    };
    let inbox = inbox.clone();
    Reply::Later(Box::pin(async move {
        let mut response = match answer.await {
            Ok(Answer::Stream(pipe, events)) => pipe::response(pipe, events, inbox, ticket),
            Ok(Answer::Flow(mut flow, events)) => {
                if let Some(error) = flow.refused().await {
                    ticket.finish();
                    refusal(&error)
                } else {
                    flows::response(*flow, events, ticket)
                }
            }
            Ok(Answer::Full(response)) => {
                ticket.finish();
                response
            }
            Ok(Answer::File(file)) => {
                ticket.finish();
                file.serve(file_ask.unwrap_or_default()).await
            }
            Ok(Answer::Download(file)) => {
                ticket.finish();
                file.serve(file_ask.unwrap_or_default()).await
            }
            // The Python side is gone, for example after its loop has closed.
            _ => {
                ticket.finish();
                Error::Internal.into()
            }
        };
        if let Some((languages, language)) = spoken {
            languages.label(language, &mut response);
        }
        name(&request, &mut response);
        response
    }))
}
