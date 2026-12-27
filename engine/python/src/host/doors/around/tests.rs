//! The two steps with a module and a handler made of closures.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use http::{HeaderMap, Method, StatusCode};
use v2_abi::OK;
use v2_core::Parts;
use v2_loader::cell_answer;
use v2_runtime::{App, Head, Route, Service};

use super::*;

/// What the module answers, and what it was told.
#[derive(Default)]
struct Fake {
    /// None: let the handler run. Some: answer this status instead.
    refuse: Option<i64>,
    /// `after` fails.
    broken: bool,
    told: Arc<Mutex<Vec<i64>>>,
}

fn whole(status: i64, body: &str) -> Owned {
    let body = Owned::Bytes(Bytes::copy_from_slice(body.as_bytes()));
    Owned::List(vec![Owned::Int(status), Owned::List(Vec::new()), body])
}

impl Services for Fake {
    fn ask(&self, after: bool, args: &Cell<'_>) -> Option<Pending> {
        let value = if after {
            let Value::List([_, status, _]) = args.get() else { return None };
            let Value::Int(status) = status.get() else { return None };
            self.told.lock().expect("lock").push(status);
            Owned::Null
        } else {
            self.refuse.map_or(Owned::Int(7), |status| whole(status, "pay"))
        };
        let status = if after && self.broken { v2_abi::FAILED } else { OK };
        let answer = v2_loader::into_result(cell_answer(status, value));
        Some(Box::pin(async move { answer }))
    }
}

fn around(fake: Fake, deadline: Duration) -> Around {
    Around {
        services: Box::new(fake),
        handler: "A.make".into(),
        path: "/a".into(),
        headers: Vec::new(),
        options: Vec::new(),
        deadline,
        seats: seats(),
    }
}

fn call() -> Call {
    let app = App::new(vec![Route::new(Method::POST, "/a", |_, _| Reply::Now(Error::Internal.into()))]);
    let headers = HeaderMap::new();
    let head = Head { method: &Method::POST, path: "/a", query: "", headers: &headers, peer: None };
    app.expect("app").admit(&head).expect("admitted")
}

async fn answer(reply: Reply) -> Response {
    match reply {
        Reply::Now(response) => response,
        Reply::Later(work) => work.await,
    }
}

fn run_of(
    fake: Fake,
    handler: impl Fn() -> Reply + Send + Sync + 'static,
) -> (Response, Vec<i64>, usize) {
    let told = Arc::clone(&fake.told);
    let ran = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&ran);
    let inner: Inner = Box::new(move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
        handler()
    });
    let operation = around(fake, Duration::from_millis(50)).around(inner);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
    let response = runtime.block_on(answer(operation(call(), Bytes::new())));
    let told = told.lock().expect("lock").clone();
    (response, told, ran.load(Ordering::Relaxed))
}

fn done() -> Reply {
    Reply::Now(Response::json(b"1".to_vec()))
}

#[test]
fn before_may_answer_instead_of_the_handler() {
    let fake = Fake { refuse: Some(402), ..Fake::default() };
    let (response, told, ran) = run_of(fake, done);
    assert_eq!((response.status, ran), (StatusCode::PAYMENT_REQUIRED, 0));
    assert!(told.is_empty());
}

#[test]
fn after_is_told_once_how_the_handler_ended() {
    let (response, told, ran) = run_of(Fake::default(), done);
    assert_eq!((response.status, ran), (StatusCode::OK, 1));
    assert_eq!(told, [200]);
    let (response, told, _) = run_of(Fake::default(), || panic!("handler"));
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(told, [500]);
    let slow = || Reply::Later(Box::pin(std::future::pending()));
    let (response, told, _) = run_of(Fake::default(), slow);
    assert_eq!(response.status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(told, [504]);
}

#[test]
fn nothing_is_given_away_without_the_step() {
    // A body in parts cannot be told, so it is not sent.
    let parts = || Reply::Now(Response::json(Vec::new()).parts(Parts::new(Bytes::new(), |_| std::task::Poll::Ready(None))));
    let (response, told, _) = run_of(Fake::default(), parts);
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(response.parts.is_none());
    assert_eq!(told, [500]);
    let fake = Fake { broken: true, ..Fake::default() };
    let (response, _, _) = run_of(fake, done);
    assert_ne!(response.status, StatusCode::OK);
}

#[test]
fn a_client_that_leaves_does_not_stop_the_steps() {
    let fake = Fake::default();
    let told = Arc::clone(&fake.told);
    let inner: Inner = Box::new(|_, _| {
        Reply::Later(Box::pin(async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            Response::json(b"1".to_vec())
        }))
    });
    let operation = around(fake, Duration::from_secs(5)).around(inner);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("runtime");
    runtime.block_on(async {
        let reply = answer(operation(call(), Bytes::new()));
        // Dropped after the task has started, as when the client leaves.
        assert!(tokio::time::timeout(Duration::from_millis(1), reply).await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    assert_eq!(*told.lock().expect("lock"), [200]);
}
