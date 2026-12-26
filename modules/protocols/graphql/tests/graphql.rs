//! GraphQL documents over a real connection. The planner is a stand-in: it
//! takes a JSON list of field numbers.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use http::{Method, Request, StatusCode, Version};
use v2_core::Response;
use v2_graphql::{
    GraphqlCall, GraphqlFailure, GraphqlFieldSpec, GraphqlPlan, GraphqlPlanner, GraphqlPrepared,
};
use v2_kit::{Answer, TestServer, until};
use v2_runtime::{Reply, Route};
use v2_security::{Caller, StaticTokens};
use v2_transport::Limits;
use v2_transport::protocol::Protocols;

struct Planner;

impl GraphqlPlanner for Planner {
    fn prepare(&self, body: Bytes) -> Result<GraphqlPrepared, GraphqlFailure> {
        let fields: Vec<usize> =
            serde_json::from_slice(&body).map_err(|_| GraphqlFailure::Validation)?;
        let call = |index| GraphqlCall {
            index,
            values: HashMap::new(),
            body: Bytes::new(),
        };
        Ok(GraphqlPrepared {
            calls: fields.into_iter().map(call).collect(),
            finish: Box::new(|results| {
                let texts: Vec<String> = results
                    .into_iter()
                    .map(|one| match one.code {
                        Some(code) => code,
                        None => String::from_utf8(one.response.to_vec()).unwrap(),
                    })
                    .collect();
                Ok(texts.join(",").into())
            }),
        })
    }
}

async fn start(limits: Limits) -> TestServer {
    let field = |path: &str| GraphqlFieldSpec {
        method: "GET".into(),
        path: path.into(),
        path_names: Vec::new(),
        query_names: Vec::new(),
        has_body: false,
    };
    let plan = GraphqlPlan::new(vec![field("/one"), field("/mine")], Arc::new(Planner)).unwrap();
    let answer = |text: &'static str| move |_, _| Reply::Now(Response::json(text.into()));
    let tokens = StaticTokens::new(&[("key", Caller { id: 1, tenant: 1 })]);
    let routes = vec![
        Route::new(Method::GET, "/one", answer("1")),
        Route::new(Method::GET, "/mine", answer("2")).bearer(Arc::new(tokens)),
    ];
    let protocols = Protocols {
        calls: vec![Arc::new(plan)],
        ..Protocols::default()
    };
    TestServer::start(routes, limits, protocols).await
}

async fn ask(server: &TestServer, version: Version, key: &str, document: &'static str) -> Answer {
    let request = Request::post("https://localhost/graphql")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(Bytes::from_static(document.as_bytes()).into())
        .unwrap();
    server.send(version, request).await
}

#[tokio::test]
async fn each_field_runs_its_route_with_the_callers_rights() {
    // One place is enough: the document gives its own back before its calls.
    let server = start(Limits {
        max_inflight: 1,
        ..Limits::default()
    })
    .await;
    let mine = ask(&server, Version::HTTP_2, "key", "[0,1,0]").await;
    assert_eq!(
        (mine.status, &mine.body[..]),
        (StatusCode::OK, &b"1,2,1"[..])
    );
    until(|| server.stats().in_flight == 0).await;
    let other = ask(&server, Version::HTTP_11, "wrong", "[0,1]").await;
    assert_eq!(other.body, "1,E_UNAUTHORIZED");
    // Two documents and five calls.
    until(|| server.stats().served == 7 && server.stats().in_flight == 0).await;
}

#[tokio::test]
async fn a_bad_document_runs_nothing() {
    let server = start(Limits::default()).await;
    let bad = ask(&server, Version::HTTP_2, "key", "{").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        bad.body,
        r#"{"errors":[{"message":"E_VALIDATION","extensions":{"code":"E_VALIDATION"}}]}"#
    );
    until(|| server.stats().served == 1 && server.stats().in_flight == 0).await;
}
