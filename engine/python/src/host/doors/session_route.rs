//! A `[[sessions]]` entry of a module: a session route of the app whose handler is
//! the service of the module. The service gets `[path values, headers, asker or
//! NULL, session INT, protocol or NULL]`, runs as long as the session, and
//! answers with the close code.

use std::sync::{Arc, Weak};

use bytes::Bytes;
use http::Method;
use v2_abi::{Answer, Cell, Value, level, shape};
use v2_core::Error;
use v2_loader::{SessionSpec, Set, WebRoute, write_log};
use v2_runtime::{Call, Reply, Route, SessionInput, SessionRule, choose_protocol};

use super::asker::{Lease, with_asker};
use super::session::Open;
use super::web::{Shared, pairs, text};
use super::web_answer::failed;
use crate::host::who::of_call;

/// The route of one session of a module. It keeps the set weakly.
pub(super) fn route(
    set: &Arc<Set>,
    service: u32,
    spec: &WebRoute,
    session: &SessionSpec,
    shared: &Shared<'_>,
) -> Route {
    let rule = SessionRule {
        input: SessionInput::Raw { text: session.text, binary: session.binary },
        origins: shared.origins.clone(),
        protocols: session.protocols.clone(),
    };
    let spec = Arc::new(spec.clone());
    let weak = Arc::downgrade(set);
    let patience = shared.patience;
    let operation = {
        let spec = spec.clone();
        move |call: Call, _: Bytes| run(&weak, service, &spec, patience, call)
    };
    let mut route = Route::new(Method::GET, &spec.path, operation)
        .request(true)
        .raw_query(true)
        .max_body(spec.max_body)
        .tenants(shared.tenants.clone());
    route = shared.door.guard(route);
    if spec.public {
        route = route.optional();
    }
    if let Some(permission) = &session.allow {
        route = route.allow(permission);
    }
    route.session(rule)
}

fn run(
    weak: &Weak<Set>,
    service: u32,
    spec: &WebRoute,
    patience: std::time::Duration,
    mut call: Call,
) -> Reply {
    let Some(set) = weak.upgrade() else {
        return Reply::Now(Error::Busy.into());
    };
    let (Some(raw), Some(link), Some(session)) = (call.request.take(), call.session.clone(), &spec.session) else {
        return Reply::Now(Error::Internal.into());
    };
    let who = of_call(&mut call);
    // No end of its own: the handle ends with the session.
    let Ok(lease) = Lease::of(who.as_ref(), call.depth, None) else {
        return Reply::Now(Error::Busy.into());
    };
    if let Some(handle) = lease.as_ref().map(Lease::number) {
        // Over for the client, or its rights ended: the handler may not act for it any more.
        link.on_end(move || v2_loader::close_handle(handle));
    }
    let pairs = match pairs(spec, &raw.headers, None, false) {
        Ok(pairs) => pairs,
        Err(error) => return Reply::Now(error.into()),
    };
    let Ok(protocol) = choose_protocol(&session.protocols, &raw.headers) else {
        return Reply::Now(Error::BadRequest.into());
    };
    let Some(open) = Open::register(&spec.module, link.clone(), patience) else {
        return Reply::Now(Error::Busy.into());
    };
    let values: Vec<Cell<'_>> = raw.params.iter().map(|part| text(part)).collect();
    let pairs: Vec<[Cell<'_>; 2]> = pairs.iter().map(|(name, value)| [text(name), text(value)]).collect();
    let rows: Vec<Cell<'_>> = pairs.iter().map(|pair| Cell::list(pair).unwrap_or(Cell::NULL)).collect();
    let pending = with_asker(lease.as_ref(), who.as_ref(), |asker| {
        let items = [
            Cell::list(&values).unwrap_or(Cell::NULL),
            Cell::list(&rows).unwrap_or(Cell::NULL),
            asker,
            Cell::int(open.number()),
            protocol.map_or(Cell::NULL, text),
        ];
        Cell::list(&items).map(|args| set.call(service, &args))
    });
    let Ok(pending) = pending else {
        return Reply::Now(Error::Internal.into());
    };
    Reply::Later(Box::pin(async move {
        let _lease = lease;
        // Dropped before the answer: the session is ended for who still waits.
        let open = open;
        match pending.await {
            Ok(answer) => {
                // What the module sent still goes out: only a close, never an end.
                link.close(close_code(&answer));
                open.answered();
                v2_core::Response::empty(http::StatusCode::OK)
            }
            Err(error) => {
                open.answered();
                failed(&error)
            }
        }
    }))
}

/// Nothing is 1000. A number is a close code that a module may use.
fn close_code(answer: &Answer) -> u16 {
    let code = match answer.shape() {
        shape::NOTHING => Some(1000),
        shape::CELL => match answer.cell() {
            Value::Null => Some(1000),
            Value::Int(code) => u16::try_from(code).ok().filter(|code| allowed(*code)),
            _ => None,
        },
        _ => None,
    };
    code.unwrap_or_else(|| {
        write_log(
            level::ERROR,
            "a session service answered something that is no close code. Answer nothing, 1000, or 3000 to 4999.",
        );
        1011
    })
}

/// The close codes that the app and a module may choose.
pub(super) fn allowed(code: u16) -> bool {
    code == 1000 || (3000..=4999).contains(&code)
}
