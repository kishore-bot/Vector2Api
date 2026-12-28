use std::os::fd::BorrowedFd;

use http::{HeaderMap, Method, StatusCode};
use rustix::event::{PollFd, PollFlags, poll};
use v2_runtime::{App, Head, Route, Service};

use bytes::Bytes;
use v2_runtime::Reply;

use super::*;
use crate::bridge::work_queue::WorkReply;

/// How often the event was signaled since the last read.
fn signals(inbox: &Inbox) -> u64 {
    // SAFETY: `inbox` keeps the descriptor open during the borrow.
    let event = unsafe { BorrowedFd::borrow_raw(inbox.fd()) };
    let mut count = [0; 8];
    rustix::io::read(event, &mut count).map_or(0, |_| u64::from_ne_bytes(count))
}

fn app(inbox: &Arc<Inbox>) -> App {
    let route = Route::new(Method::GET, "/", operation(inbox.clone(), 0));
    App::new(vec![route]).unwrap()
}

fn call(app: &App) -> Reply {
    let head = Head {
        method: &Method::GET,
        path: "/",
        query: "",
        headers: &HeaderMap::new(),
        peer: None,
    };
    let call = app.admit(&head).map_err(|refusal| refusal.status).unwrap();
    app.run(call, Bytes::new())
}

#[tokio::test]
async fn calls_of_one_turn_need_one_signal_and_all_get_their_answer() {
    let inbox = Inbox::new(8).unwrap();
    let app = app(&inbox);
    tokio::spawn(inbox.clone().announce());
    // The first one does not wait. The others share a signal, also when Python
    // has answered the first one already.
    let first = call(&app);
    assert_eq!(signals(&inbox), 1);
    let mut messages = inbox.take(2);
    let replies = [first, call(&app), call(&app), call(&app)];
    assert_eq!(signals(&inbox), 0);
    tokio::task::yield_now().await;
    assert_eq!(signals(&inbox), 1);

    // The second part of a batch gets a signal of its own.
    messages.extend(inbox.take(2));
    assert_eq!(signals(&inbox), 1);
    messages.extend(inbox.take(2));
    assert_eq!(signals(&inbox), 0);
    assert_eq!(messages.len(), 4);

    for message in messages {
        let Message::Call(job) = message else {
            panic!("not a call")
        };
        let answer = Answer::Full(Response::empty(StatusCode::OK));
        assert!(job.reply.send(answer).is_ok());
    }
    for reply in replies {
        let Reply::Later(answer) = reply else {
            panic!("answered too early")
        };
        assert_eq!(answer.await.status, StatusCode::OK);
    }

    // After a busy turn the first call waits for the others too.
    let late = call(&app);
    assert_eq!(signals(&inbox), 0);
    tokio::task::yield_now().await;
    assert_eq!(signals(&inbox), 1);
    inbox.take(2);
    drop(late);
    assert_eq!(signals(&inbox), 1);
    inbox.take(2);

    // A control message does not wait for the next turn.
    inbox.push(Message::Stopped(0));
    assert_eq!(signals(&inbox), 1);
}

fn job() -> WorkJob {
    WorkJob {
        id: 0,
        work: 0,
        who: None,
        input: Data::Object(Vec::new()),
        seconds: 1,
        name: None,
        reply: WorkReply::empty(),
    }
}

#[tokio::test]
async fn work_takes_no_place_of_a_request_and_cannot_starve() {
    let inbox = Inbox::new(2).unwrap();
    let app = app(&inbox);
    for _ in 0..3 {
        assert!(inbox.push_work(job()).is_ok());
    }
    assert_eq!(signals(&inbox), 1);
    // Work does not fill the queue of requests.
    let replies = [call(&app), call(&app)];
    assert_eq!(inbox.queue_depth(), 2);
    let batch = inbox.take(2);
    let work = |m: &Message| matches!(m, Message::Work(_));
    assert_eq!(batch.iter().filter(|m| work(m)).count(), 1, "one goes each turn");
    assert_eq!(batch.len(), 3);
    assert!(inbox.take(8).iter().all(work));
    drop(replies);
}

#[tokio::test]
async fn a_cancelled_run_leaves_the_queue_and_a_stop_takes_no_new_one() {
    let inbox = Inbox::new(2).unwrap();
    let first = inbox.push_work(job()).ok().unwrap();
    inbox.cancel_work(first);
    assert!(inbox.take(8).is_empty());
    // One that is gone already is told to Python.
    inbox.cancel_work(first);
    assert!(matches!(inbox.take(8)[..], [Message::CancelWork(id)] if id == first));
    assert!(inbox.push_work(job()).is_ok());
    assert_eq!(inbox.close_work(true).len(), 1);
    assert!(inbox.push_work(job()).is_err());
    assert!(inbox.take(8).is_empty());
    // Only a second stop that cuts off says so.
    inbox.close_work(false);
    assert!(inbox.take(8).is_empty());
    inbox.close_work(true);
    assert!(matches!(inbox.take(8)[..], [Message::CancelAllWork]));
}

#[tokio::test]
async fn a_cancelled_call_leaves_the_next_one_its_signal() {
    let inbox = Inbox::new(8).unwrap();
    let app = app(&inbox);
    tokio::spawn(inbox.clone().announce());
    // Later calls of the same turn are not signaled at once.
    let open = call(&app);
    assert_eq!(inbox.take(8).len(), 1);
    // The client leaves before the turn ends, then a new one comes.
    drop(call(&app));
    let next = call(&app);
    tokio::task::yield_now().await;
    assert_eq!(signals(&inbox), 1);
    assert_eq!(inbox.take(8).len(), 1);
    // The client leaves and nobody follows: no signal, and the next still gets one.
    drop(call(&app));
    tokio::task::yield_now().await;
    assert_eq!(signals(&inbox), 0);
    let last = call(&app);
    tokio::task::yield_now().await;
    assert_eq!(signals(&inbox), 1);
    drop((open, next, last));
}

/// Python is a thread that sleeps until the event, as the asyncio loop does.
/// A lost signal leaves a call without an answer and ends in the time limit.
#[tokio::test]
async fn no_signal_is_lost_under_load_with_cancelled_calls() {
    const CLIENTS: usize = 40;
    const CALLS: usize = 500;
    let inbox = Inbox::new(CLIENTS * 2).unwrap();
    let app = Arc::new(app(&inbox));
    tokio::spawn(inbox.clone().announce());
    let python = std::thread::spawn({
        let inbox = inbox.clone();
        move || {
            loop {
                // SAFETY: `inbox` keeps the descriptor open during the borrow.
                let event = unsafe { BorrowedFd::borrow_raw(inbox.fd()) };
                let mut wait = [PollFd::new(&event, PollFlags::IN)];
                let _ = poll(&mut wait, None);
                for message in inbox.take(3) {
                    match message {
                        Message::Call(job) => {
                            let answer = Answer::Full(Response::empty(StatusCode::OK));
                            let _ = job.reply.send(answer);
                        }
                        Message::Stopped(_) => return,
                        _ => {}
                    }
                }
            }
        }
    });
    let clients: Vec<_> = (0..CLIENTS)
        .map(|client| {
            let app = app.clone();
            tokio::spawn(async move {
                for n in 0..CALLS {
                    let Reply::Later(answer) = call(&app) else {
                        panic!("answered too early")
                    };
                    if (n + client) % 7 == 0 {
                        drop(answer);
                        tokio::task::yield_now().await;
                    } else {
                        assert_eq!(answer.await.status, StatusCode::OK);
                    }
                }
            })
        })
        .collect();
    let all = async {
        for client in clients {
            client.await.unwrap();
        }
    };
    let limit = std::time::Duration::from_secs(60);
    let done = tokio::time::timeout(limit, all).await;
    inbox.push(Message::Stopped(0));
    python.join().unwrap();
    assert!(done.is_ok(), "a call never got its answer");
}
