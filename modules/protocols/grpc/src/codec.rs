//! A bounded protobuf codec and operation mapping for gRPC over HTTP/2.

use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::io::{self, Write};

use bytes::{BufMut, Bytes, BytesMut};
use http::{Method, Uri};
use prost_reflect::prost::Message;
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MessageDescriptor, ReflectMessage, Value,
};
use serde_json::{Map, Number, Value as Json};

use crate::PREFIX;
use crate::wire::GrpcStatus;

const MAX_DESCRIPTORS: usize = 1024 * 1024;
const MAX_METHODS: usize = 1024;
const MAX_DEPTH: usize = 64;

/// Application operation and protobuf names assembled from one contract.
pub struct GrpcMethodSpec {
    pub rpc: String,
    pub request_name: String,
    pub response_name: String,
    pub http_method: String,
    pub http_path: String,
    pub path_names: Vec<String>,
    pub query_names: Vec<String>,
    pub has_body: bool,
    pub streaming: bool,
}

/// Reason a local descriptor plan could not be loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrpcConfigError {
    Limits,
    Descriptors,
    Method,
}

impl fmt::Display for GrpcConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Limits => {
                "reduce the gRPC service to at most 1024 methods and 1 MiB of descriptors"
            }
            Self::Descriptors => {
                "regenerate the protobuf descriptors from the application contracts"
            }
            Self::Method => "regenerate the gRPC method mapping from the application contracts",
        })
    }
}

impl std::error::Error for GrpcConfigError {}

/// The compiled mapping of RPC paths to the application's existing operations.
pub struct GrpcPlan(HashMap<String, GrpcMethod>);

impl GrpcPlan {
    /// Compile and check the descriptor set before opening the listener.
    pub fn new(descriptor: &[u8], specs: Vec<GrpcMethodSpec>) -> Result<Self, GrpcConfigError> {
        if descriptor.len() > MAX_DESCRIPTORS || specs.len() > MAX_METHODS {
            return Err(GrpcConfigError::Limits);
        }
        let pool = DescriptorPool::decode(descriptor).map_err(|_| GrpcConfigError::Descriptors)?;
        let mut methods = HashMap::with_capacity(specs.len());
        for spec in specs {
            let method = GrpcMethod::compile(&pool, &spec).ok_or(GrpcConfigError::Method)?;
            if methods.insert(spec.rpc, method).is_some() {
                return Err(GrpcConfigError::Method);
            }
        }
        Ok(Self(methods))
    }

    pub(crate) fn method(&self, rpc: &str) -> Option<&GrpcMethod> {
        self.0.get(rpc)
    }
}

#[derive(Clone)]
pub(crate) struct GrpcMethod {
    request: MessageDescriptor,
    response: MessageDescriptor,
    method: Method,
    /// The HTTP path with `{name}` for each path value, as the route is written.
    template: String,
    segments: Vec<PathSegment>,
    query: Vec<(String, FieldDescriptor)>,
    body: Option<FieldDescriptor>,
    value: Option<FieldDescriptor>,
    streaming: bool,
}

#[derive(Clone)]
enum PathSegment {
    Literal(String),
    Parameter(FieldDescriptor),
}

pub(crate) struct GrpcInput {
    pub(crate) method: Method,
    pub(crate) uri: Uri,
    pub(crate) body: Bytes,
}

impl GrpcMethod {
    fn compile(pool: &DescriptorPool, spec: &GrpcMethodSpec) -> Option<Self> {
        let (service, name) = spec.rpc.strip_prefix('/')?.split_once('/')?;
        let rpc = pool
            .get_service_by_name(service)?
            .methods()
            .find(|rpc| rpc.name() == name)?;
        let (request, response) = (rpc.input(), rpc.output());
        if request.full_name() != spec.request_name
            || response.full_name() != spec.response_name
            || rpc.is_client_streaming()
            || rpc.is_server_streaming() != spec.streaming
        {
            return None;
        }
        let method = Method::from_bytes(spec.http_method.as_bytes()).ok()?;
        let template = spec.http_path.strip_prefix('/')?;
        let mut params = spec.path_names.iter();
        let segments = template
            .split('/')
            .map(|part| {
                if let Some(name) = part.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                    if params.next()? != name {
                        return None;
                    }
                    scalar_field(&request, &format!("path_{name}")).map(PathSegment::Parameter)
                } else {
                    Some(PathSegment::Literal(part.to_owned()))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        if params.next().is_some() {
            return None;
        }
        let query = spec
            .query_names
            .iter()
            .map(|name| {
                Some((
                    name.clone(),
                    scalar_field(&request, &format!("query_{name}"))?,
                ))
            })
            .collect::<Option<Vec<_>>>()?;
        let body = request.get_field_by_name("body");
        if body.is_some() != spec.has_body
            || request.fields().len()
                != spec.path_names.len() + query.len() + usize::from(spec.has_body)
        {
            return None;
        }
        let value = response.get_field_by_name("value");
        if response.fields().len() != usize::from(value.is_some()) {
            return None;
        }
        Some(Self {
            request,
            response,
            method,
            template: spec.http_path.clone(),
            segments,
            query,
            body,
            value,
            streaming: spec.streaming,
        })
    }

    pub(crate) fn streaming(&self) -> bool {
        self.streaming
    }

    /// The HTTP method and path template of the route, which is known before the message is read.
    pub(crate) fn route(&self) -> (&Method, &str) {
        (&self.method, &self.template)
    }

    pub(crate) fn decode(&self, framed: Bytes, limit: usize) -> Result<GrpcInput, GrpcStatus> {
        let size = message_size(&framed, limit)?;
        if framed.len() != PREFIX + size {
            return Err(GrpcStatus::InvalidArgument);
        }
        let message = DynamicMessage::decode(self.request.clone(), framed.slice(PREFIX..))
            .map_err(|_| GrpcStatus::InvalidArgument)?;
        let mut target = String::new();
        // A request path can grow up to three times when percent-encoded.
        let target_limit = limit.saturating_mul(3).saturating_add(4096);
        for segment in &self.segments {
            target.push('/');
            match segment {
                PathSegment::Literal(part) => target.push_str(part),
                PathSegment::Parameter(field) => {
                    if !message.has_field(field) {
                        return Err(GrpcStatus::InvalidArgument);
                    }
                    let value = message.get_field(field);
                    let scalar = parameter(value.as_ref()).ok_or(GrpcStatus::InvalidArgument)?;
                    if scalar.is_empty() {
                        return Err(GrpcStatus::InvalidArgument);
                    }
                    percent_encode(&mut target, &scalar);
                }
            }
            if target.len() > target_limit {
                return Err(GrpcStatus::ResourceExhausted);
            }
        }
        let mut separator = '?';
        for (name, field) in &self.query {
            if message.has_field(field) {
                let value = message.get_field(field);
                let scalar = parameter(value.as_ref()).ok_or(GrpcStatus::InvalidArgument)?;
                target.push(separator);
                separator = '&';
                percent_encode(&mut target, name);
                target.push('=');
                percent_encode(&mut target, &scalar);
                if target.len() > target_limit {
                    return Err(GrpcStatus::ResourceExhausted);
                }
            }
        }
        let uri = target.parse().map_err(|_| GrpcStatus::InvalidArgument)?;
        let body = if let Some(field) = &self.body {
            if !message.has_field(field) {
                return Err(GrpcStatus::InvalidArgument);
            }
            let mut budget = Budget::new(limit);
            let body = decode_value(message.get_field(field).as_ref(), &mut budget, 0)?;
            json_bytes(&body, limit)?
        } else {
            Bytes::new()
        };
        Ok(GrpcInput {
            method: self.method.clone(),
            uri,
            body,
        })
    }

    pub(crate) fn encode(&self, json: &[u8], limit: usize) -> Result<Bytes, GrpcStatus> {
        if json.len() > limit {
            return Err(GrpcStatus::ResourceExhausted);
        }
        let mut reply = DynamicMessage::new(self.response.clone());
        let value = if json.is_empty() {
            Json::Null
        } else {
            serde_json::from_slice(json).map_err(|_| GrpcStatus::Internal)?
        };
        if let Some(field) = &self.value {
            let mut budget = Budget::new(limit);
            let value = encode_value(&field.kind(), &value, &mut budget, 0)?;
            reply
                .try_set_field(field, value)
                .map_err(|_| GrpcStatus::Internal)?;
        } else if !value.is_null() {
            return Err(GrpcStatus::Internal);
        }
        let size = reply.encoded_len();
        if size > limit {
            return Err(GrpcStatus::ResourceExhausted);
        }
        let length = u32::try_from(size).map_err(|_| GrpcStatus::ResourceExhausted)?;
        let mut frame = BytesMut::with_capacity(PREFIX + size);
        frame.put_u8(0);
        frame.put_u32(length);
        reply.encode(&mut frame).map_err(|_| GrpcStatus::Internal)?;
        Ok(frame.freeze())
    }
}

fn scalar_field(descriptor: &MessageDescriptor, name: &str) -> Option<FieldDescriptor> {
    let field = descriptor.get_field_by_name(name)?;
    (!field.is_list()
        && matches!(
            field.kind(),
            Kind::Bool | Kind::Int64 | Kind::Double | Kind::String
        ))
    .then_some(field)
}

fn parameter(value: &Value) -> Option<String> {
    match value {
        Value::Bool(value) => Some(value.to_string()),
        Value::I64(value) => Some(value.to_string()),
        Value::F64(value) if value.is_finite() => Some(value.to_string()),
        Value::String(value) => Some(value.clone()),
        _ => None,
    }
}

fn percent_encode(output: &mut String, text: &str) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            write!(output, "%{byte:02X}").expect("writing into String is infallible");
        }
    }
}

struct Budget(usize);

impl Budget {
    fn new(limit: usize) -> Self {
        // Small protobuf values can expand to several bytes of JSON. Charge
        // intermediate allocations too, before allocating the final body.
        Self(limit.saturating_mul(8).saturating_add(128))
    }

    fn use_bytes(&mut self, count: usize) -> Result<(), GrpcStatus> {
        self.0 = self
            .0
            .checked_sub(count)
            .ok_or(GrpcStatus::ResourceExhausted)?;
        Ok(())
    }
}

fn decode_value(value: &Value, budget: &mut Budget, depth: usize) -> Result<Json, GrpcStatus> {
    if depth > MAX_DEPTH {
        return Err(GrpcStatus::ResourceExhausted);
    }
    budget.use_bytes(1)?;
    match value {
        Value::Bool(value) => Ok(Json::Bool(*value)),
        Value::I64(value) => Ok(Json::Number(Number::from(*value))),
        Value::F64(value) => Number::from_f64(*value)
            .map(Json::Number)
            .ok_or(GrpcStatus::InvalidArgument),
        Value::String(value) => {
            budget.use_bytes(value.len())?;
            Ok(Json::String(value.clone()))
        }
        Value::List(values) => values
            .iter()
            .map(|item| decode_value(item, budget, depth + 1))
            .collect(),
        Value::Message(value) => decode_object(value, budget, depth + 1),
        _ => Err(GrpcStatus::InvalidArgument),
    }
}

fn decode_object(
    message: &DynamicMessage,
    budget: &mut Budget,
    depth: usize,
) -> Result<Json, GrpcStatus> {
    let descriptor = message.descriptor();
    let name = descriptor.name();
    if name.starts_with("VectorList_") {
        let items = message
            .get_field_by_name("items")
            .ok_or(GrpcStatus::InvalidArgument)?;
        return decode_value(items.as_ref(), budget, depth);
    }
    if name.starts_with("VectorNullable_") {
        if let Some((_, value)) = message.fields().find(|(field, _)| field.name() == "value") {
            return decode_value(value, budget, depth);
        }
        if message.fields().any(|(field, _)| field.name() == "null") {
            return Ok(Json::Null);
        }
        return Err(GrpcStatus::InvalidArgument);
    }
    let mut object = Map::new();
    for (field, value) in message.fields() {
        budget.use_bytes(field.name().len())?;
        object.insert(field.name().to_owned(), decode_value(value, budget, depth)?);
    }
    Ok(Json::Object(object))
}

fn encode_value(
    kind: &Kind,
    value: &Json,
    budget: &mut Budget,
    depth: usize,
) -> Result<Value, GrpcStatus> {
    if depth > MAX_DEPTH {
        return Err(GrpcStatus::ResourceExhausted);
    }
    budget.use_bytes(1)?;
    if let Kind::Message(descriptor) = kind {
        return encode_object(descriptor, value, budget, depth + 1).map(Value::Message);
    }
    let encoded = match kind {
        Kind::Bool => value.as_bool().map(Value::Bool),
        Kind::Int64 => value.as_i64().map(Value::I64),
        Kind::Double => value.as_f64().map(Value::F64),
        Kind::String => value.as_str().map(|text| Value::String(text.to_owned())),
        _ => None,
    }
    .ok_or(GrpcStatus::Internal)?;
    if let Value::String(text) = &encoded {
        budget.use_bytes(text.len())?;
    }
    Ok(encoded)
}

fn encode_object(
    descriptor: &MessageDescriptor,
    value: &Json,
    budget: &mut Budget,
    depth: usize,
) -> Result<DynamicMessage, GrpcStatus> {
    let mut message = DynamicMessage::new(descriptor.clone());
    let name = descriptor.name();
    if name == "VectorJson" {
        let binary = json_bytes(value, budget.0)?;
        budget.use_bytes(binary.len())?;
        set(&mut message, "json", Value::Bytes(binary))?;
    } else if name.starts_with("VectorList_") {
        let field = descriptor
            .get_field_by_name("items")
            .ok_or(GrpcStatus::Internal)?;
        let values = value.as_array().ok_or(GrpcStatus::Internal)?;
        let encoded = values
            .iter()
            .map(|item| encode_value(&field.kind(), item, budget, depth))
            .collect::<Result<Vec<_>, _>>()?;
        message
            .try_set_field(&field, Value::List(encoded))
            .map_err(|_| GrpcStatus::Internal)?;
    } else if name.starts_with("VectorNullable_") {
        if value.is_null() {
            set(&mut message, "null", Value::Bool(true))?;
        } else {
            let field = descriptor
                .get_field_by_name("value")
                .ok_or(GrpcStatus::Internal)?;
            let encoded = encode_value(&field.kind(), value, budget, depth)?;
            message
                .try_set_field(&field, encoded)
                .map_err(|_| GrpcStatus::Internal)?;
        }
    } else {
        let object = value.as_object().ok_or(GrpcStatus::Internal)?;
        for (name, item) in object {
            let field = descriptor
                .get_field_by_name(name)
                .ok_or(GrpcStatus::Internal)?;
            let encoded = encode_value(&field.kind(), item, budget, depth)?;
            message
                .try_set_field(&field, encoded)
                .map_err(|_| GrpcStatus::Internal)?;
        }
    }
    Ok(message)
}

fn set(message: &mut DynamicMessage, name: &str, value: Value) -> Result<(), GrpcStatus> {
    let field = message
        .descriptor()
        .get_field_by_name(name)
        .ok_or(GrpcStatus::Internal)?;
    message
        .try_set_field(&field, value)
        .map_err(|_| GrpcStatus::Internal)
}

fn json_bytes(value: &Json, limit: usize) -> Result<Bytes, GrpcStatus> {
    let mut out = LimitedJson {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut out, value).map_err(|_| GrpcStatus::ResourceExhausted)?;
    Ok(out.bytes.into())
}

struct LimitedJson {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for LimitedJson {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if input.len() > self.limit - self.bytes.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn message_size(frame: &[u8], limit: usize) -> Result<usize, GrpcStatus> {
    let [flag, hi, mid, low, lo, ..] = frame else {
        return Err(GrpcStatus::InvalidArgument);
    };
    match flag {
        0 => {}
        1 => return Err(GrpcStatus::Unimplemented),
        _ => return Err(GrpcStatus::InvalidArgument),
    }
    let size = u32::from_be_bytes([*hi, *mid, *low, *lo]) as usize;
    if size > limit.min(usize::MAX - PREFIX) {
        return Err(GrpcStatus::ResourceExhausted);
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
    use prost_reflect::prost_types::{
        DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet,
        MethodDescriptorProto, OneofDescriptorProto, ServiceDescriptorProto,
    };

    use super::*;

    fn field(name: &str, number: i32, ty: Type, type_name: Option<&str>) -> FieldDescriptorProto {
        FieldDescriptorProto {
            name: Some(name.into()),
            number: Some(number),
            label: Some(Label::Optional as i32),
            r#type: Some(ty as i32),
            type_name: type_name.map(str::to_owned),
            ..Default::default()
        }
    }

    fn descriptor(name: &str, fields: Vec<FieldDescriptorProto>) -> DescriptorProto {
        DescriptorProto {
            name: Some(name.into()),
            field: fields,
            ..Default::default()
        }
    }

    fn fixture() -> (Vec<u8>, GrpcMethodSpec) {
        let mut repeated = field("items", 1, Type::Message, Some(".vector2.VectorNullable_4"));
        repeated.label = Some(Label::Repeated as i32);
        let mut inner = field("value", 1, Type::Int64, None);
        inner.oneof_index = Some(0);
        let mut null = field("null", 2, Type::Bool, None);
        null.oneof_index = Some(0);
        let mut nullable = descriptor("VectorNullable_4", vec![inner, null]);
        nullable.oneof_decl.push(OneofDescriptorProto {
            name: Some("kind".into()),
            ..Default::default()
        });
        let descriptors = FileDescriptorSet {
            file: vec![FileDescriptorProto {
                name: Some("fixture.proto".into()),
                package: Some("vector2".into()),
                syntax: Some("proto2".into()),
                message_type: vec![
                    descriptor(
                        "Request",
                        vec![
                            field("path_item", 1, Type::String, None),
                            field("query_enabled", 2, Type::Bool, None),
                            field("body", 3, Type::Message, Some(".vector2.VectorList_3")),
                        ],
                    ),
                    descriptor(
                        "Reply",
                        vec![field(
                            "value",
                            1,
                            Type::Message,
                            Some(".vector2.VectorList_3"),
                        )],
                    ),
                    descriptor("VectorList_3", vec![repeated]),
                    nullable,
                ],
                service: vec![ServiceDescriptorProto {
                    name: Some("Orders".into()),
                    method: vec![MethodDescriptorProto {
                        name: Some("Save".into()),
                        input_type: Some(".vector2.Request".into()),
                        output_type: Some(".vector2.Reply".into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        };
        let method = GrpcMethodSpec {
            rpc: "/vector2.Orders/Save".into(),
            request_name: "vector2.Request".into(),
            response_name: "vector2.Reply".into(),
            http_method: "POST".into(),
            http_path: "/orders/{item}".into(),
            path_names: vec!["item".into()],
            query_names: vec!["enabled".into()],
            has_body: true,
            streaming: false,
        };
        (descriptors.encode_to_vec(), method)
    }

    fn frame(message: DynamicMessage) -> Bytes {
        let mut framed = BytesMut::new();
        framed.put_u8(0);
        framed.put_u32(u32::try_from(message.encoded_len()).unwrap());
        message.encode(&mut framed).unwrap();
        framed.freeze()
    }

    #[test]
    fn validates_the_descriptor_route_and_cardinality() {
        let (bytes, mut spec) = fixture();
        spec.streaming = true;
        assert!(matches!(
            GrpcPlan::new(&bytes, vec![spec]),
            Err(GrpcConfigError::Method)
        ));
        let (bytes, mut spec) = fixture();
        spec.path_names = vec!["different".into()];
        assert!(matches!(
            GrpcPlan::new(&bytes, vec![spec]),
            Err(GrpcConfigError::Method)
        ));
        let (bytes, spec) = fixture();
        let plan = GrpcPlan::new(&bytes, vec![spec]).unwrap();
        assert!(!plan.method("/vector2.Orders/Save").unwrap().streaming());
        assert!(plan.method("/vector2.Orders/Other").is_none());
    }

    #[test]
    fn renders_path_query_and_lossless_json_from_protobuf_presence() {
        let (bytes, spec) = fixture();
        let plan = GrpcPlan::new(&bytes, vec![spec]).unwrap();
        let method = plan.method("/vector2.Orders/Save").unwrap();
        let mut request = DynamicMessage::new(method.request.clone());
        set(&mut request, "path_item", Value::String("a/b ?".into())).unwrap();
        set(&mut request, "query_enabled", Value::Bool(false)).unwrap();
        let list = method.body.as_ref().unwrap().kind();
        let mut budget = Budget::new(1024);
        let input = serde_json::json!([i64::MAX, null]);
        set(
            &mut request,
            "body",
            encode_value(&list, &input, &mut budget, 0).unwrap(),
        )
        .unwrap();
        let converted = method.decode(frame(request), 1024).unwrap();
        assert_eq!(converted.uri.path(), "/orders/a%2Fb%20%3F");
        assert_eq!(converted.uri.query(), Some("enabled=false"));
        assert_eq!(converted.method, Method::POST);
        assert_eq!(converted.body, b"[9223372036854775807,null]"[..]);
    }

    #[test]
    fn encodes_exact_reply_envelopes_for_wrapped_list_and_null() {
        let (bytes, spec) = fixture();
        let plan = GrpcPlan::new(&bytes, vec![spec]).unwrap();
        let method = plan.method("/vector2.Orders/Save").unwrap();
        let wire = method.encode(b"[null,0]", 1024).unwrap();
        assert_eq!(wire[0], 0);
        assert_eq!(message_size(&wire, 1024).unwrap(), wire.len() - PREFIX);
        let reply = DynamicMessage::decode(method.response.clone(), wire.slice(PREFIX..)).unwrap();
        let decoded = decode_value(
            reply.get_field_by_name("value").unwrap().as_ref(),
            &mut Budget::new(1024),
            0,
        )
        .unwrap();
        assert_eq!(decoded, serde_json::json!([null, 0]));
        assert_eq!(
            method.encode(b"[null,0]", 1),
            Err(GrpcStatus::ResourceExhausted)
        );
    }

    #[test]
    fn limits_request_to_one_complete_uncompressed_message() {
        for (wire, expected) in [
            (&b"\0\0\0\0\0"[..], Ok(0)),
            (&b"\0\0\0\0"[..], Err(GrpcStatus::InvalidArgument)),
            (&b"\0\0\0\x01\0"[..], Err(GrpcStatus::ResourceExhausted)),
            (&b"\x01\0\0\0\0"[..], Err(GrpcStatus::Unimplemented)),
        ] {
            assert_eq!(message_size(wire, 32), expected);
        }
        let (bytes, spec) = fixture();
        let plan = GrpcPlan::new(&bytes, vec![spec]).unwrap();
        let method = plan.method("/vector2.Orders/Save").unwrap();
        for wire in [&b"\0\0\0\0\x01"[..], &b"\0\0\0\0\0x"[..]] {
            let read = method.decode(Bytes::from_static(wire), 32);
            assert_eq!(read.err(), Some(GrpcStatus::InvalidArgument));
        }
    }
}
