//! Protobuf messages to JSON and back, by the model of the app and the numbers
//! of the committed file. All sizes are bounded.

use std::io::{self, Write};

use prost_reflect::prost::Message as _;
use prost_reflect::prost_types::field_descriptor_proto::{Label, Type};
use prost_reflect::prost_types::{DescriptorProto, FieldDescriptorProto, FileDescriptorProto, FileDescriptorSet};
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor, Value};
use serde_json::{Map, Number, Value as Json};

use crate::model::{Api, Field, Kind};
use crate::numbers::Proto;
use crate::wire::GrpcStatus;

/// The messages of the app, ready to be read and written.
pub(crate) struct Codec {
    api: Api,
    messages: Vec<(MessageDescriptor, Vec<u32>)>,
}

fn described(api: &Api, proto: &Proto, field: &Field, number: u32) -> FieldDescriptorProto {
    let (ty, type_name) = match field.kind {
        Kind::Bool => (Type::Bool, None),
        Kind::Int => (Type::Int64, None),
        Kind::Double => (Type::Double, None),
        Kind::Text => (Type::String, None),
        Kind::Json => (Type::Bytes, None),
        Kind::Message(at) => (Type::Message, Some(format!(".{}.{}", proto.package, api.messages[at].name))),
    };
    let label = if field.repeated { Label::Repeated } else { Label::Optional };
    FieldDescriptorProto {
        name: Some(field.name.clone()),
        number: i32::try_from(number).ok(),
        label: Some(label as i32),
        r#type: Some(ty as i32),
        type_name,
        ..Default::default()
    }
}

impl Codec {
    /// `proto` is the file that fits `api`.
    pub(crate) fn new(api: Api, proto: &Proto) -> Result<Self, String> {
        let unfit = || "the .proto file does not fit the app. Run vector2 grpc proto".to_owned();
        let mut types = Vec::with_capacity(api.messages.len());
        let mut numbers = Vec::with_capacity(api.messages.len());
        for message in &api.messages {
            let known = proto.messages.get(&message.name).ok_or_else(unfit)?;
            let mut fields = Vec::with_capacity(message.fields.len());
            let mut order = Vec::with_capacity(message.fields.len());
            for field in &message.fields {
                let number = known.fields.get(&field.name).ok_or_else(unfit)?.number;
                order.push(number);
                fields.push(described(&api, proto, field, number));
            }
            types.push(DescriptorProto { name: Some(message.name.clone()), field: fields, ..Default::default() });
            numbers.push(order);
        }
        let file = FileDescriptorProto {
            name: Some("app.proto".into()),
            package: Some(proto.package.clone()),
            syntax: Some("proto2".into()),
            message_type: types,
            ..Default::default()
        };
        let pool = DescriptorPool::from_file_descriptor_set(FileDescriptorSet { file: vec![file] })
            .map_err(|error| format!("the gRPC messages cannot be made: {error}"))?;
        let messages = api
            .messages
            .iter()
            .zip(numbers)
            .map(|(message, order)| {
                let found = pool.get_message_by_name(&format!("{}.{}", proto.package, message.name));
                found.map(|found| (found, order)).ok_or_else(unfit)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { api, messages })
    }

    pub(crate) fn api(&self) -> &Api {
        &self.api
    }

    /// The JSON of one framed request: `limit` bytes of message and of JSON at most.
    pub(crate) fn decode(&self, at: usize, framed: &[u8], limit: usize) -> Result<Vec<u8>, GrpcStatus> {
        let body = crate::wire::unframe(framed, limit)?;
        let message = DynamicMessage::decode(self.messages[at].0.clone(), body)
            .map_err(|_| GrpcStatus::InvalidArgument)?;
        let value = self.read_message(at, &message)?;
        let mut out = Limited { bytes: Vec::new(), limit };
        serde_json::to_writer(&mut out, &value).map_err(|_| GrpcStatus::ResourceExhausted)?;
        Ok(out.bytes)
    }

    fn read_message(&self, at: usize, message: &DynamicMessage) -> Result<Json, GrpcStatus> {
        let (descriptor, numbers) = &self.messages[at];
        let mut object = Map::new();
        for (field, &number) in self.api.messages[at].fields.iter().zip(numbers) {
            let described = descriptor.get_field(number).ok_or(GrpcStatus::Internal)?;
            let value = if field.repeated {
                let list = message.get_field(&described);
                let list = list.as_list().unwrap_or_default();
                if list.is_empty() && !field.required {
                    None
                } else {
                    let items = list.iter().map(|item| self.read_value(field.kind, item));
                    Some(Json::Array(items.collect::<Result<_, _>>()?))
                }
            } else if message.has_field(&described) {
                Some(self.read_value(field.kind, message.get_field(&described).as_ref())?)
            } else {
                (field.required && field.nullable).then_some(Json::Null)
            };
            if self.api.messages[at].wrap {
                return Ok(value.unwrap_or(Json::Null));
            }
            if let Some(value) = value {
                object.insert(field.name.clone(), value);
            }
        }
        Ok(Json::Object(object))
    }

    fn read_value(&self, kind: Kind, value: &Value) -> Result<Json, GrpcStatus> {
        match (kind, value) {
            (Kind::Bool, Value::Bool(value)) => Ok(Json::Bool(*value)),
            (Kind::Int, Value::I64(value)) => Ok(Json::from(*value)),
            (Kind::Double, Value::F64(value)) => {
                Number::from_f64(*value).map(Json::Number).ok_or(GrpcStatus::InvalidArgument)
            }
            (Kind::Text, Value::String(text)) => Ok(Json::String(text.clone())),
            (Kind::Json, Value::Bytes(text)) => {
                serde_json::from_slice(text).map_err(|_| GrpcStatus::InvalidArgument)
            }
            (Kind::Message(at), Value::Message(message)) => self.read_message(at, message),
            _ => Err(GrpcStatus::InvalidArgument),
        }
    }

    /// The framed message of the JSON that a route answered.
    pub(crate) fn encode(&self, at: usize, json: &[u8], limit: usize) -> Result<Vec<u8>, GrpcStatus> {
        if json.len() > limit {
            return Err(GrpcStatus::ResourceExhausted);
        }
        let value = match json {
            [] => None,
            json => Some(serde_json::from_slice(json).map_err(|_| GrpcStatus::Internal)?),
        };
        let message = match &value {
            Some(value) => self.write_message(at, value)?,
            None => DynamicMessage::new(self.messages[at].0.clone()),
        };
        let size = message.encoded_len();
        if size > limit {
            return Err(GrpcStatus::ResourceExhausted);
        }
        Ok(crate::wire::frame(&message.encode_to_vec()))
    }

    fn write_message(&self, at: usize, value: &Json) -> Result<DynamicMessage, GrpcStatus> {
        let (descriptor, numbers) = &self.messages[at];
        let shape = &self.api.messages[at];
        let mut message = DynamicMessage::new(descriptor.clone());
        let mut set = |field: &Field, number: u32, value: &Json| {
            // A field that is left out says null.
            if value.is_null() && field.kind != Kind::Json {
                return Ok(());
            }
            let described = descriptor.get_field(number).ok_or(GrpcStatus::Internal)?;
            let value = if field.repeated {
                let items = value.as_array().ok_or(GrpcStatus::Internal)?;
                let items = items.iter().map(|item| self.write_value(field.kind, item));
                Value::List(items.collect::<Result<_, _>>()?)
            } else {
                self.write_value(field.kind, value)?
            };
            message.try_set_field(&described, value).map_err(|_| GrpcStatus::Internal)
        };
        if shape.wrap {
            let (field, &number) = shape.fields.first().zip(numbers.first()).ok_or(GrpcStatus::Internal)?;
            set(field, number, value)?;
        } else {
            let object = value.as_object().ok_or(GrpcStatus::Internal)?;
            for (name, value) in object {
                let found = shape.fields.iter().zip(numbers).find(|(field, _)| field.name == *name);
                let (field, &number) = found.ok_or(GrpcStatus::Internal)?;
                set(field, number, value)?;
            }
        }
        Ok(message)
    }

    fn write_value(&self, kind: Kind, value: &Json) -> Result<Value, GrpcStatus> {
        match kind {
            Kind::Bool => value.as_bool().map(Value::Bool),
            Kind::Int => value.as_i64().map(Value::I64),
            Kind::Double => value.as_f64().map(Value::F64),
            Kind::Text => value.as_str().map(|text| Value::String(text.to_owned())),
            Kind::Json => Some(Value::Bytes(value.to_string().into())),
            Kind::Message(at) => return self.write_message(at, value).map(Value::Message),
        }
        .ok_or(GrpcStatus::Internal)
    }
}

struct Limited {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Limited {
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
