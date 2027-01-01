use std::time::Duration;

use serde_json::json;
use v2_sdk::Val;

use crate::codec::Codec;
use crate::model::{self, Route};
use crate::numbers::{self, Proto};
use crate::settings::Config;
use crate::wire::{self, GrpcStatus};
use crate::health;

fn route(number: i64, name: &str, input: serde_json::Value, output: Option<serde_json::Value>) -> Route {
    Route {
        number,
        name: name.into(),
        stream: false,
        public: false,
        input: input.to_string(),
        output: output.map(|schema| schema.to_string()),
    }
}

fn object(properties: serde_json::Value, required: &[&str]) -> serde_json::Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn orders() -> Route {
    let input = object(
        json!({
            "id": {"type": "integer"},
            "tags": {"type": "array", "items": {"type": "string"}},
            "note": {"anyOf": [{"type": "string"}, {"type": "null"}]},
            "extra": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
        }),
        &["id", "tags", "note"],
    );
    let output = json!({"type": "array", "items": object(json!({"id": {"type": "integer"}}), &["id"])});
    route(0, "Orders.get", input, Some(output))
}

fn codec(routes: &[Route]) -> (Codec, Proto) {
    let (api, _) = model::build(routes).expect("model");
    let proto = numbers::merge(&api, "app", &Proto::default());
    (Codec::new(api, &proto).expect("codec"), proto)
}

#[test]
fn a_request_and_its_answer_keep_their_json() {
    let (codec, _) = codec(&[orders()]);
    let method = codec.api().methods[0].clone();
    // id = 0 (field by name order: extra 1, id 2, note 3, tags 4), tags = [].
    let framed = wire::frame(&[0x10, 0x00]);
    let input = codec.decode(method.request, &framed, 1024).expect("input");
    let input: serde_json::Value = serde_json::from_slice(&input).expect("JSON");
    assert_eq!(input, json!({"id": 0, "note": null, "tags": []}));
    let reply = codec.encode(method.response, br#"[{"id":7}]"#, 1024).expect("reply");
    assert_eq!(reply, wire::frame(&[0x0a, 0x02, 0x08, 0x07]));
}

#[test]
fn a_message_over_the_limit_stops_before_any_work() {
    let (codec, _) = codec(&[orders()]);
    let method = codec.api().methods[0].clone();
    let framed = wire::frame(&[0x10, 0x00]);
    assert_eq!(codec.decode(method.request, &framed, 1), Err(GrpcStatus::ResourceExhausted));
    assert_eq!(codec.decode(method.request, &framed[..4], 64), Err(GrpcStatus::InvalidArgument));
    assert_eq!(codec.encode(method.response, br#"[{"id":7}]"#, 4), Err(GrpcStatus::ResourceExhausted));
}

#[test]
fn a_number_is_never_used_for_another_field() {
    let first = route(0, "A.b", object(json!({"x": {"type": "string"}, "y": {"type": "string"}}), &[]), None);
    let (api, _) = model::build(&[first]).expect("model");
    let old = numbers::merge(&api, "app", &Proto::default());
    // y goes, z comes, x changes its type.
    let second = route(0, "A.b", object(json!({"x": {"type": "integer"}, "z": {"type": "string"}}), &[]), None);
    let (api, _) = model::build(&[second]).expect("model");
    let new = numbers::merge(&api, "app", &old);
    let request = &new.messages["ABRequest"];
    assert_eq!(request.reserved.iter().copied().collect::<Vec<_>>(), [1, 2]);
    assert_eq!((request.fields["x"].number, request.fields["z"].number), (3, 4));
    // A text that becomes JSON is another field.
    let text = route(0, "A.c", object(json!({"v": {"type": "string"}}), &[]), None);
    let (api, _) = model::build(&[text]).expect("model");
    let before = numbers::merge(&api, "app", &Proto::default());
    let any = json!({"anyOf": [{"type": "string"}, {"type": "integer"}]});
    let (api, _) = model::build(&[route(0, "A.c", object(json!({"v": any}), &[]), None)]).expect("model");
    let after = numbers::merge(&api, "app", &before);
    assert_ne!(after, before);
    assert_eq!(after.messages["ACRequest"].fields["v"].number, 2);
    assert_eq!(after.messages["ACRequest"].reserved.iter().copied().collect::<Vec<_>>(), [1]);
    // A route that goes keeps its messages, so it cannot start at 1 again.
    let gone = numbers::merge(&model::Api::default(), "app", &new);
    assert_eq!(gone.messages["ABRequest"].reserved.len(), 4);
    assert_eq!(numbers::parse(&numbers::render(&gone)).expect("ours"), gone);
}

#[test]
fn the_file_is_read_back_and_a_changed_one_does_not_fit() {
    let (api, _) = model::build(&[orders()]).expect("model");
    let proto = numbers::merge(&api, "app", &Proto::default());
    let text = numbers::render(&proto);
    assert!(text.contains("rpc Get(OrdersGetRequest) returns (OrdersGetResponse);"), "{text}");
    assert_eq!(numbers::parse(&text).expect("ours"), proto);
    let twice = text.replace("optional int64 id = 2;", "optional int64 id = 1;");
    assert!(numbers::parse(&twice).is_err());
    let renamed = numbers::parse(&text.replace(" note = ", " other = ")).expect("well formed");
    assert_ne!(numbers::merge(&api, "app", &renamed), renamed);
}

#[test]
fn a_stream_carries_json_and_a_name_twice_is_refused() {
    let mut stream = route(3, "Orders.watch", object(json!({}), &[]), None);
    stream.stream = true;
    let (codec, proto) = codec(&[stream]);
    assert!(proto.services["Orders"]["Watch"].stream);
    let method = codec.api().methods[0].clone();
    let reply = codec.encode(method.response, br#"{"a":1}"#, 64).expect("reply");
    assert_eq!(reply, wire::frame(b"\x0a\x07{\"a\":1}"));
    let empty = object(json!({}), &[]);
    let two = [route(0, "A.get_it", empty.clone(), None), route(1, "A.get__it", empty, None)];
    assert!(model::build(&two).is_err());
}

#[test]
fn the_head_of_a_call_and_its_time() {
    let headers = [("content-type", "application/grpc+proto"), ("te", "trailers"), ("grpc-timeout", "4m")];
    assert_eq!(wire::request("POST", "", &headers), Ok(Some(Duration::from_millis(4))));
    assert_eq!(wire::request("GET", "", &headers), Err(GrpcStatus::InvalidArgument));
    // A browser form cannot send this type, so no other site calls with a cookie.
    assert_eq!(wire::request("POST", "", &[("content-type", "text/plain")]), Err(GrpcStatus::Unimplemented));
    for bad in ["0S", "1s", "999999999n", "", "é"] {
        let headers = [("content-type", "application/grpc"), ("grpc-timeout", bad)];
        assert_eq!(wire::request("POST", "", &headers), Err(GrpcStatus::InvalidArgument), "{bad}");
    }
}

#[test]
fn a_refusal_is_a_class_and_nothing_of_the_inside() {
    for (http, code) in [(401, "16"), (402, "7"), (403, "7"), (404, "5"), (422, "3"), (429, "8"), (500, "13")] {
        let status = GrpcStatus::from_http(http);
        assert_eq!(status.code(), code, "{http}");
        assert!(status.message().len() < 24);
    }
}

#[test]
fn health_knows_the_app_and_its_services() {
    let serving = wire::frame(&[0x08, 0x01]);
    let serves = |name: &str| name == "app.Orders";
    assert_eq!(health::check(&wire::frame(&[]), 64, serves), Ok(serving.clone()));
    assert_eq!(health::check(&wire::frame(b"\x0a\x0aapp.Orders"), 64, serves), Ok(serving));
    assert_eq!(health::check(&wire::frame(b"\x0a\x01x"), 64, serves), Err(GrpcStatus::NotFound));
}

#[test]
fn settings_keep_the_file_inside_the_app() {
    let pair = |key: &str, value: Val| vec![(key.to_owned(), value)];
    for bad in ["../x.proto", "/etc/x.proto", "x.txt"] {
        assert!(Config::from_pairs(pair("proto", Val::from(bad))).is_err(), "{bad}");
    }
    assert!(Config::from_pairs(pair("package", Val::from("grpc.health.v1"))).is_err());
    assert!(Config::from_pairs(pair("max_message", Val::Int(1))).is_err());
    assert!(Config::from_pairs(pair("max_messages", Val::Int(5))).is_ok());
}
