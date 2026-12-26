//! gRPC calls over a real HTTP/2 connection.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::task::Poll;

use bytes::Bytes;
use http::{Method, Request, Version};
use prost_reflect::prost::Message;
use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
use prost_reflect::prost_types::{
    DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet,
    MethodDescriptorProto, ServiceDescriptorProto,
};
use v2_core::{Parts, Response};
use v2_grpc::{GrpcMethodSpec, GrpcPlan};
use v2_kit::{Answer, TestServer, until};
use v2_router::Param;
use v2_runtime::{Reply, Route};
use v2_security::{Caller, StaticTokens};
use v2_transport::Limits;
use v2_transport::protocol::Protocols;

fn message(name: &str, field: &str) -> DescriptorProto {
    DescriptorProto {
        name: Some(name.into()),
        field: vec![FieldDescriptorProto {
            name: Some(field.into()),
            number: Some(1),
            label: Some(Label::Optional as i32),
            r#type: Some(Type::String as i32),
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// Get and Secret answer once, Watch and Wait stream.
fn plan() -> GrpcPlan {
    let rpcs = [
        ("Get", "/orders/{item}", false),
        ("Secret", "/secret/{item}", false),
        ("Watch", "/watch/{item}", true),
        ("Wait", "/wait/{item}", true),
    ];
    let files = FileDescriptorSet {
        file: vec![FileDescriptorProto {
            name: Some("shop.proto".into()),
            package: Some("shop".into()),
            syntax: Some("proto2".into()),
            message_type: vec![message("Ask", "path_item"), message("Reply", "value")],
            service: vec![ServiceDescriptorProto {
                name: Some("Orders".into()),
                method: rpcs
                    .iter()
                    .map(|(name, _, streaming)| MethodDescriptorProto {
                        name: Some((*name).into()),
                        input_type: Some(".shop.Ask".into()),
                        output_type: Some(".shop.Reply".into()),
                        server_streaming: Some(*streaming),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let specs = rpcs
        .iter()
        .map(|(name, path, streaming)| GrpcMethodSpec {
            rpc: format!("/shop.Orders/{name}"),
            request_name: "shop.Ask".into(),
            response_name: "shop.Reply".into(),
            http_method: "GET".into(),
            http_path: (*path).into(),
            path_names: vec!["item".into()],
            query_names: Vec::new(),
            has_body: false,
            streaming: *streaming,
        })
        .collect();
    GrpcPlan::new(&files.encode_to_vec(), specs).unwrap()
}

struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
    }
}

async fn start(stopped: Arc<AtomicBool>) -> TestServer {
    let item = || vec![Param::text("item", 20)];
    let get = |path: &str| {
        Route::new(Method::GET, path, |call, _| {
            let v2_schema::Value::Text(item) = &call.path[0] else {
                panic!("a text")
            };
            Reply::Now(Response::json(format!("\"got {item}\"").into_bytes()))
        })
        .path_params(item())
    };
    let tokens = StaticTokens::new(&[("key", Caller { id: 1, tenant: 1 })]);
    let routes = vec![
        get("/orders/{item}"),
        get("/secret/{item}").bearer(Arc::new(tokens)),
        Route::new(Method::GET, "/watch/{item}", |_, _| {
            // Two lines arrive together, one alone.
            let mut parts = vec!["\"c\"\n", "\"a\"\n\"b\"\n"];
            Reply::Now(
                Response::json(Vec::new()).parts(Parts::new(Bytes::new(), move |_| {
                    Poll::Ready(parts.pop().map(|part| Ok(Bytes::from(part))))
                })),
            )
        })
        .path_params(item()),
        Route::new(Method::GET, "/wait/{item}", move |_, _| {
            let held = Dropped(stopped.clone());
            Reply::Now(
                Response::json(Vec::new()).parts(Parts::new(Bytes::new(), move |_| {
                    assert!(!held.0.load(SeqCst));
                    Poll::Pending
                })),
            )
        })
        .path_params(item()),
    ];
    let protocols = Protocols {
        calls: vec![Arc::new(plan())],
        ..Protocols::default()
    };
    TestServer::start(routes, Limits::default(), protocols).await
}

async fn call(server: &TestServer, rpc: &str, extra: &[(&str, &str)]) -> Answer {
    // Field 1 of the message: the text "x".
    let body = Bytes::from_static(b"\0\0\0\0\x03\x0a\x01x");
    let mut request = Request::post(format!("https://localhost/shop.Orders/{rpc}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers");
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    server
        .send(Version::HTTP_2, request.body(body.into()).unwrap())
        .await
}

fn reply(text: &str) -> Vec<u8> {
    let size = u8::try_from(text.len()).unwrap();
    [&[0, 0, 0, 0, size + 2, 0x0a, size][..], text.as_bytes()].concat()
}

#[tokio::test]
async fn one_message_and_a_stream_end_with_status_0() {
    let server = start(Arc::default()).await;
    let one = call(&server, "Get", &[]).await;
    assert_eq!(one.headers["content-type"], "application/grpc");
    assert_eq!(one.body, reply("got x"));
    assert_eq!(one.trailers["grpc-status"], "0");
    let many = call(&server, "Watch", &[]).await;
    assert_eq!(many.body, [reply("a"), reply("b"), reply("c")].concat());
    assert_eq!(many.trailers["grpc-status"], "0");
    until(|| server.stats().served == 2 && server.stats().in_flight == 0).await;
}

#[tokio::test]
async fn refusals_are_a_status_in_the_trailers() {
    let server = start(Arc::default()).await;
    for (rpc, status) in [("Nothing", "12"), ("Secret", "16")] {
        let refused = call(&server, rpc, &[]).await;
        assert_eq!(refused.status, 200);
        assert!(refused.body.is_empty());
        assert_eq!(refused.trailers["grpc-status"], status, "{rpc}");
    }
    let allowed = call(&server, "Secret", &[("authorization", "Bearer key")]).await;
    assert_eq!(allowed.trailers["grpc-status"], "0");
}

#[tokio::test]
async fn the_clients_deadline_ends_a_stream_and_its_source() {
    let stopped = Arc::new(AtomicBool::new(false));
    let server = start(stopped.clone()).await;
    let late = call(&server, "Wait", &[("grpc-timeout", "100m")]).await;
    assert_eq!(late.trailers["grpc-status"], "4");
    until(|| stopped.load(SeqCst) && server.stats().in_flight == 0).await;
}

#[tokio::test]
async fn plain_http_works_next_to_grpc() {
    let server = start(Arc::default()).await;
    for version in [Version::HTTP_11, Version::HTTP_2] {
        let request = Request::get("https://localhost/orders/7").header("host", "localhost");
        let answer = server
            .send(version, request.body(Bytes::new().into()).unwrap())
            .await;
        assert_eq!(answer.body, "\"got 7\"");
        assert!(answer.trailers.is_empty());
    }
}
