//! Stack samples of a running application.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, Method};
use v2_core::profile::{INTERVAL, MAX_DURATION, StartError, is_sampling, start, stop};
use v2_router::{Param, QuerySchema};
use v2_runtime::native::{ListQuery, MemoryTable};
use v2_runtime::{App, Head, Reply, Route, Service};
use v2_security::{Caller, StaticTokens};

#[test]
fn collects_runtime_stacks_only_during_a_session() {
    let table = MemoryTable::new(&[], vec![vec![]]);
    let list = ListQuery::new(Arc::new(table), 0);
    let auth = StaticTokens::new(&[("demo", Caller { id: 0, tenant: 0 })]);
    let route = Route::list("/test", list)
        .bearer(Arc::new(auth))
        .query(QuerySchema::new(vec![Param::int("limit", 1, 10)]));
    let app = App::new(vec![route]).unwrap();
    let invoke = move || {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer demo".parse().unwrap());
        let head = Head {
            method: &Method::GET,
            path: "/test",
            query: "limit=1",
            headers: &headers,
            peer: None,
        };
        let Reply::Now(response) = app.run(app.admit(&head).unwrap(), Bytes::new()) else {
            panic!("expected an immediate native reply");
        };
        assert!(response.status.is_success());
    };
    assert_eq!(start(Duration::ZERO), Err(StartError::Duration));
    assert_eq!(start(MAX_DURATION + INTERVAL), Err(StartError::Duration));
    assert!(!is_sampling());
    invoke();
    assert!(stop().is_empty());
    start(Duration::from_secs(5)).unwrap();
    assert!(is_sampling());
    assert_eq!(start(MAX_DURATION), Err(StartError::Busy));
    std::thread::spawn(invoke).join().unwrap();
    let samples = stop();
    assert!(!is_sampling());
    assert!(samples.iter().any(|(stack, count)| {
        *count == 1
            && stack
                .iter()
                .any(|frame| frame.replace(">::", "::").contains("ListQuery::run"))
    }));
    assert!(stop().is_empty());
}
