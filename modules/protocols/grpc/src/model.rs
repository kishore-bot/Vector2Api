//! The services and messages of the app, from its routes. Field numbers come
//! from the committed file (`numbers`).

use std::collections::{BTreeMap, HashMap};

use serde_json::Value as Json;

use crate::schema::{self, Prop, Shape};

/// The most routes and messages.
const MAX_METHODS: usize = 1024;
const MAX_MESSAGES: usize = 8192;

/// One route as `engine.routes/1` gives it.
#[derive(Debug, Clone)]
pub(crate) struct Route {
    pub number: i64,
    pub name: String,
    pub stream: bool,
    pub public: bool,
    pub input: String,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    Int,
    Double,
    Text,
    Json,
    /// The message at this place of `Api::messages`.
    Message(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Field {
    pub name: String,
    pub kind: Kind,
    pub repeated: bool,
    pub required: bool,
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub name: String,
    pub fields: Vec<Field>,
    /// The JSON value is the value of the one field, not an object of fields.
    pub wrap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Method {
    pub service: String,
    pub name: String,
    /// The number of the route for `engine.call/1`.
    pub route: i64,
    pub request: usize,
    pub response: usize,
    pub stream: bool,
    /// No login is needed.
    pub public: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Api {
    pub messages: Vec<Message>,
    pub methods: Vec<Method>,
}

/// Whether this is a protobuf name.
pub(crate) fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn pascal(name: &str) -> String {
    let parts = name.split('_').filter(|part| !part.is_empty());
    parts
        .map(|part| {
            let mut chars = part.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(chars).collect::<String>()
        })
        .collect()
}

struct Build {
    messages: Vec<Message>,
    names: BTreeMap<String, usize>,
}

impl Build {
    fn add(&mut self, name: &str, wrap: bool) -> Result<usize, String> {
        if self.messages.len() >= MAX_MESSAGES {
            return Err(format!("the types of the app need more than {MAX_MESSAGES} gRPC messages"));
        }
        let at = self.messages.len();
        if self.names.insert(name.to_owned(), at).is_some() {
            return Err(format!("two types would be the message {name}. Rename a handler or a field"));
        }
        self.messages.push(Message { name: name.to_owned(), fields: Vec::new(), wrap });
        Ok(at)
    }

    /// The message `name` of an object.
    fn object(&mut self, name: &str, props: &[Prop]) -> Result<usize, String> {
        let at = self.add(name, false)?;
        for prop in props {
            let field = self.field(name, prop)?;
            self.messages[at].fields.push(field);
        }
        Ok(at)
    }

    fn field(&mut self, parent: &str, prop: &Prop) -> Result<Field, String> {
        let name = format!("{parent}_{}", prop.name);
        let (kind, repeated) = match &prop.shape {
            // A list that may be left out or be null needs a message, which can be absent.
            Shape::List(item) if !prop.required || prop.nullable => {
                (Kind::Message(self.list(&format!("{name}_list"), item)?), false)
            }
            // A list in a list is a message of its own.
            Shape::List(item) => (self.kind(&name, item)?, true),
            other => (self.kind(&name, other)?, false),
        };
        let Prop { required, nullable, .. } = *prop;
        Ok(Field { name: prop.name.clone(), kind, repeated, required, nullable })
    }

    fn kind(&mut self, name: &str, shape: &Shape) -> Result<Kind, String> {
        Ok(match shape {
            Shape::Bool => Kind::Bool,
            Shape::Int => Kind::Int,
            Shape::Double => Kind::Double,
            Shape::Text => Kind::Text,
            Shape::Json => Kind::Json,
            Shape::Object(props) => Kind::Message(self.object(name, props)?),
            Shape::List(item) => Kind::Message(self.list(name, item)?),
        })
    }

    fn list(&mut self, name: &str, item: &Shape) -> Result<usize, String> {
        let at = self.add(name, true)?;
        let kind = self.kind(&format!("{name}_item"), item)?;
        let field = Field { name: "items".into(), kind, repeated: true, required: true, nullable: false };
        self.messages[at].fields.push(field);
        Ok(at)
    }

    /// The response message: an object is itself; anything else is `value`.
    fn response(&mut self, name: &str, shape: (Shape, bool)) -> Result<usize, String> {
        match shape {
            (Shape::Object(props), false) => self.object(name, &props),
            (shape, nullable) => {
                let at = self.add(name, true)?;
                let prop = Prop { name: "value".into(), shape, required: true, nullable };
                let field = self.field(name, &prop)?;
                self.messages[at].fields.push(field);
                Ok(at)
            }
        }
    }
}

fn parsed(text: &str) -> Result<Json, String> {
    serde_json::from_str(text).map_err(|_| "engine.routes/1 gave a schema that is no JSON".to_owned())
}

/// The services of the routes, and the routes that have no gRPC name.
pub(crate) fn build(routes: &[Route]) -> Result<(Api, Vec<String>), String> {
    if routes.len() > MAX_METHODS {
        return Err(format!("gRPC takes {MAX_METHODS} routes at most"));
    }
    let mut build = Build { messages: Vec::new(), names: BTreeMap::new() };
    let mut methods = Vec::new();
    let mut left_out = Vec::new();
    let mut seen: HashMap<(String, String), &str> = HashMap::new();
    for route in routes {
        let (unit, method) = route.name.rsplit_once('.').unwrap_or(("App", &route.name));
        let (unit, method) = (pascal(&unit.replace('.', "_")), pascal(method));
        if !is_name(&unit) || !is_name(&method) {
            left_out.push(route.name.clone());
            continue;
        }
        if let Some(other) = seen.insert((unit.clone(), method.clone()), &route.name) {
            return Err(format!("{other} and {} are both {unit}/{method} in gRPC. Rename one", route.name));
        }
        let name = format!("{unit}{method}");
        let input = schema::shape(&parsed(&route.input)?).0;
        let Shape::Object(props) = input else {
            left_out.push(route.name.clone());
            continue;
        };
        let request = build.object(&format!("{name}Request"), &props)?;
        // The item type of a stream is not listed, so its messages carry JSON.
        let output = match route.output.as_deref() {
            Some(text) if !route.stream => schema::shape(&parsed(text)?),
            _ => (Shape::Json, false),
        };
        let response = build.response(&format!("{name}Response"), output)?;
        methods.push(Method { service: unit, name: method, route: route.number, request, response, stream: route.stream, public: route.public });
    }
    Ok((Api { messages: build.messages, methods }, left_out))
}
