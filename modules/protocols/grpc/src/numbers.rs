//! The committed `.proto` file, which is also the record of the field numbers.
//! A number is never used again for another field: a field that is gone stays as
//! `reserved`, and so does a message that no route uses any more.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::model::{Api, Kind, is_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Numbered {
    pub number: u32,
    pub repeated: bool,
    pub ty: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub fields: BTreeMap<String, Numbered>,
    pub reserved: BTreeSet<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rpc {
    pub request: String,
    pub response: String,
    pub stream: bool,
}

/// What a `.proto` file of ours says.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Proto {
    pub package: String,
    pub services: BTreeMap<String, BTreeMap<String, Rpc>>,
    pub messages: BTreeMap<String, Message>,
}

fn type_name(api: &Api, kind: Kind) -> String {
    match kind {
        Kind::Bool => "bool".into(),
        Kind::Int => "int64".into(),
        Kind::Double => "double".into(),
        Kind::Text => "string".into(),
        // Its own type, so a text that becomes JSON gets a new number.
        Kind::Json => "bytes".into(),
        Kind::Message(at) => api.messages[at].name.clone(),
    }
}

/// The file for `api`, keeping every number that `old` gave.
pub(crate) fn merge(api: &Api, package: &str, old: &Proto) -> Proto {
    let mut messages = BTreeMap::new();
    for message in &api.messages {
        let before = old.messages.get(&message.name).cloned().unwrap_or_default();
        let used = before.fields.values().map(|field| field.number).chain(before.reserved.iter().copied());
        let mut last = used.max().unwrap_or(0);
        let mut reserved = before.reserved.clone();
        let mut fields = BTreeMap::new();
        for field in &message.fields {
            let ty = type_name(api, field.kind);
            let kept = before.fields.get(&field.name).filter(|one| one.ty == ty && one.repeated == field.repeated);
            let number = kept.map(|one| one.number).unwrap_or_else(|| {
                last += 1;
                // Protobuf keeps these for itself.
                if (19_000..20_000).contains(&last) {
                    last = 20_000;
                }
                last
            });
            fields.insert(field.name.clone(), Numbered { number, repeated: field.repeated, ty });
        }
        let kept: BTreeSet<u32> = fields.values().map(|field| field.number).collect();
        reserved.extend(before.fields.values().map(|field| field.number).filter(|number| !kept.contains(number)));
        messages.insert(message.name.clone(), Message { fields, reserved });
    }
    for (name, before) in &old.messages {
        messages.entry(name.clone()).or_insert_with(|| {
            let mut reserved = before.reserved.clone();
            reserved.extend(before.fields.values().map(|field| field.number));
            Message { fields: BTreeMap::new(), reserved }
        });
    }
    let mut services: BTreeMap<String, BTreeMap<String, Rpc>> = BTreeMap::new();
    for method in &api.methods {
        let rpc = Rpc {
            request: api.messages[method.request].name.clone(),
            response: api.messages[method.response].name.clone(),
            stream: method.stream,
        };
        services.entry(method.service.clone()).or_default().insert(method.name.clone(), rpc);
    }
    Proto { package: package.to_owned(), services, messages }
}

/// The text of the file.
pub(crate) fn render(proto: &Proto) -> String {
    let mut out = String::from("// Written by `vector2 grpc proto`. Commit it: it keeps the field numbers.\n");
    let _ = write!(out, "syntax = \"proto2\";\n\npackage {};\n", proto.package);
    for (name, rpcs) in &proto.services {
        let _ = write!(out, "\nservice {name} {{\n");
        for (method, rpc) in rpcs {
            let stream = if rpc.stream { "stream " } else { "" };
            let _ = writeln!(out, "  rpc {method}({}) returns ({stream}{});", rpc.request, rpc.response);
        }
        out.push_str("}\n");
    }
    for (name, message) in &proto.messages {
        let _ = write!(out, "\nmessage {name} {{\n");
        if !message.reserved.is_empty() {
            let numbers: Vec<String> = message.reserved.iter().map(u32::to_string).collect();
            let _ = writeln!(out, "  reserved {};", numbers.join(", "));
        }
        let mut fields: Vec<_> = message.fields.iter().collect();
        fields.sort_by_key(|(_, field)| field.number);
        for (field_name, field) in fields {
            let label = if field.repeated { "repeated" } else { "optional" };
            let _ = writeln!(out, "  {label} {} {field_name} = {};", field.ty, field.number);
        }
        out.push_str("}\n");
    }
    out
}

/// Reads a file that `render` wrote. Comments and spacing may differ. `Err` says
/// which line is not of that form.
pub(crate) fn parse(text: &str) -> Result<Proto, String> {
    let mut proto = Proto::default();
    let mut block: Option<(bool, String)> = None;
    let mut taken = BTreeSet::new();
    for (at, line) in text.lines().enumerate() {
        let line = line.split("//").next().unwrap_or_default().trim();
        let bad = || format!("line {} is not as `vector2 grpc proto` writes it", at + 1);
        let words: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ';' | ',' | '='))
            .filter(|word| !word.is_empty())
            .collect();
        match (block.clone(), words.as_slice()) {
            (_, []) => {}
            (None, ["syntax", "\"proto2\""]) => {}
            (None, ["package", name]) => proto.package = (*name).to_owned(),
            (None, [kind @ ("service" | "message"), name, "{"]) if is_name(name) => {
                let service = *kind == "service";
                let new = match service {
                    true => proto.services.insert((*name).to_owned(), BTreeMap::new()).is_none(),
                    false => proto.messages.insert((*name).to_owned(), Message::default()).is_none(),
                };
                if !new {
                    return Err(bad());
                }
                taken.clear();
                block = Some((service, (*name).to_owned()));
            }
            (Some(_), ["}"]) => block = None,
            (Some((true, service)), ["rpc", name, request, "returns", rest @ ..]) => {
                let (stream, response) = match rest {
                    ["stream", response] => (true, response),
                    [response] => (false, response),
                    _ => return Err(bad()),
                };
                let rpc = Rpc { request: (*request).to_owned(), response: (*response).to_owned(), stream };
                let rpcs = proto.services.get_mut(&service).ok_or_else(bad)?;
                if rpcs.insert((*name).to_owned(), rpc).is_some() {
                    return Err(bad());
                }
            }
            (Some((false, message)), ["reserved", numbers @ ..]) => {
                let message = proto.messages.get_mut(&message).ok_or_else(bad)?;
                for number in numbers {
                    let number = number.parse().map_err(|_| bad())?;
                    if !taken.insert(number) {
                        return Err(bad());
                    }
                    message.reserved.insert(number);
                }
            }
            (Some((false, message)), [label @ ("optional" | "repeated"), ty, name, number]) => {
                let number = number.parse().map_err(|_| bad())?;
                let message = proto.messages.get_mut(&message).ok_or_else(bad)?;
                let field = Numbered { number, repeated: *label == "repeated", ty: (*ty).to_owned() };
                let ranged = (1..=536_870_911).contains(&number) && !(19_000..20_000).contains(&number);
                if !ranged || !taken.insert(number) || message.fields.insert((*name).to_owned(), field).is_some() {
                    return Err(bad());
                }
            }
            _ => return Err(bad()),
        }
    }
    if block.is_some() {
        return Err("the file ends inside a block".into());
    }
    Ok(proto)
}
