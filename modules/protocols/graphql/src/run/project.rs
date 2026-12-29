//! The answer: of the JSON of each route only the fields that were asked for, in
//! the order they were asked. A value that needs no cut is copied as it stands.

use std::collections::HashMap;

use serde_json::value::RawValue;

use super::exec::Outcome;
use super::problem::{Problem, Refused};
use crate::lang::OperationKind;
use crate::plan::{Node, Plan, quoted};
use crate::schema::{Kind, Schema, TypeRef};
use crate::settings::Config;

/// The most errors that one answer names.
const MOST_ERRORS: usize = 50;

pub(super) enum Segment {
    Key(String),
    Index(usize),
}

/// A value is missing where it must be; the error is written already.
pub(super) struct Lost;

pub(super) struct Writer<'a> {
    pub schema: &'a Schema,
    pub out: Vec<u8>,
    errors: String,
    count: usize,
    pub path: Vec<Segment>,
    limit: usize,
    /// The answer grew over `max_answer`.
    pub full: bool,
}

impl<'a> Writer<'a> {
    fn error(&mut self, problem: &Problem) {
        self.count += 1;
        if self.count > MOST_ERRORS {
            return;
        }
        let path: Vec<String> = self
            .path
            .iter()
            .map(|one| match one {
                Segment::Key(key) => quoted(key),
                Segment::Index(at) => at.to_string(),
            })
            .collect();
        if !self.errors.is_empty() {
            self.errors.push(',');
        }
        let fields = problem.fields.as_ref().map_or_else(String::new, |fields| format!(r#","fields":{fields}"#));
        self.errors.push_str(&format!(
            r#"{{"message":{},"path":[{}],"extensions":{{"code":{}{fields}}}}}"#,
            quoted(&problem.message),
            path.join(","),
            quoted(&problem.code),
        ));
    }

    /// Stops a list or an object that grows too large.
    pub(super) fn room(&mut self) -> Result<(), Lost> {
        if self.out.len() > self.limit {
            self.full = true;
        }
        match self.full {
            true => Err(Lost),
            false => Ok(()),
        }
    }

    pub(super) fn text(&mut self, text: &str) {
        self.out.extend_from_slice(text.as_bytes());
    }

    pub(super) fn key(&mut self, first: &mut bool, key: &str) {
        if !std::mem::take(first) {
            self.text(",");
        }
        self.text(&quoted(key));
        self.text(":");
    }

    fn wrong(&mut self) -> Lost {
        self.error(&Problem::new("E_INTERNAL", "the answer of the route does not fit its type"));
        Lost
    }

    /// A value of the type `ty`. `raw` is None when the route left it out.
    fn value(&mut self, ty: &TypeRef, node: &Node, raw: Option<&RawValue>) -> Result<(), Lost> {
        let raw = raw.filter(|raw| raw.get() != "null");
        match (ty, raw) {
            (TypeRef::NonNull(inner), Some(raw)) => self.present(inner, node, raw),
            (TypeRef::NonNull(_), None) => Err(self.wrong()),
            (_, None) => {
                self.text("null");
                Ok(())
            }
            (ty, Some(raw)) => {
                // A null is allowed here, so a loss below stops here.
                let (mark, depth) = (self.out.len(), self.path.len());
                if self.present(ty, node, raw).is_err() {
                    self.path.truncate(depth);
                    self.out.truncate(mark);
                    self.text("null");
                }
                Ok(())
            }
        }
    }

    fn present(&mut self, ty: &TypeRef, node: &Node, raw: &RawValue) -> Result<(), Lost> {
        self.room()?;
        let id = match ty {
            TypeRef::List(item) => {
                let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(raw.get()) else { return Err(self.wrong()) };
                self.text("[");
                for (at, one) in items.into_iter().enumerate() {
                    if at > 0 {
                        self.text(",");
                    }
                    self.path.push(Segment::Index(at));
                    self.value(item, node, Some(one))?;
                    self.path.pop();
                }
                self.text("]");
                return Ok(());
            }
            ty => ty.named(),
        };
        let schema = self.schema;
        if !matches!(schema.get(id).kind, Kind::Object(_)) {
            self.text(raw.get());
            return Ok(());
        }
        let Ok(members) = serde_json::from_str::<HashMap<String, &RawValue>>(raw.get()) else {
            return Err(self.wrong());
        };
        self.text("{");
        let mut first = true;
        for child in node.children.iter().filter(|child| child.live) {
            self.room()?;
            self.key(&mut first, &child.key);
            if child.name == "__typename" {
                self.text(&quoted(&schema.get(id).name));
                continue;
            }
            self.path.push(Segment::Key(child.key.clone()));
            self.value(&child.ty, child, members.get(&child.name).copied())?;
            self.path.pop();
        }
        self.text("}");
        Ok(())
    }

    fn root(&mut self, node: &Node, outcome: Option<&Outcome>) -> Result<(), Lost> {
        let body = match outcome {
            Some(Ok(body)) => body,
            Some(Err(problem)) => {
                self.error(problem);
                self.text("null");
                return Ok(());
            }
            // A field that runs no route, such as `_empty`.
            None => {
                self.text("null");
                return Ok(());
            }
        };
        let text = if body.is_empty() { &b"null"[..] } else { &body[..] };
        match serde_json::from_slice::<&RawValue>(text) {
            Ok(raw) => self.value(&node.ty, node, Some(raw)),
            Err(_) => {
                self.error(&Problem::internal());
                self.text("null");
                Ok(())
            }
        }
    }
}

/// The body of the answer.
pub(crate) fn answer(
    schema: &Schema,
    config: &Config,
    plan: &Plan,
    outcomes: &[Option<Outcome>],
) -> Result<Vec<u8>, Refused> {
    let mut writer = Writer {
        schema,
        out: Vec::new(),
        errors: String::new(),
        count: 0,
        path: Vec::new(),
        limit: config.max_answer,
        full: false,
    };
    let kind = match plan.kind {
        OperationKind::Query => schema.query,
        OperationKind::Mutation => schema.mutation.unwrap_or(schema.query),
        OperationKind::Subscription => schema.subscription.unwrap_or(schema.query),
    };
    writer.text("{");
    let mut first = true;
    for (node, outcome) in plan.roots.iter().zip(outcomes).filter(|(node, _)| node.live) {
        writer.key(&mut first, &node.key);
        writer.path = vec![Segment::Key(node.key.clone())];
        let done = match node.name.as_str() {
            "__typename" => {
                writer.text(&quoted(&schema.get(kind).name));
                Ok(())
            }
            "__schema" | "__type" => writer.introspect(node),
            _ => writer.root(node, outcome.as_ref()),
        };
        if done.is_err() || writer.room().is_err() {
            let why = format!("the answer is larger than {} bytes", config.max_answer);
            return Err(Refused::new(200, "E_TOO_LARGE", why));
        }
    }
    writer.text("}");
    let data = writer.out;
    let mut body = Vec::with_capacity(data.len() + writer.errors.len() + 24);
    body.push(b'{');
    if !writer.errors.is_empty() {
        body.extend_from_slice(b"\"errors\":[");
        body.extend_from_slice(writer.errors.as_bytes());
        body.extend_from_slice(b"],");
    }
    body.extend_from_slice(b"\"data\":");
    body.extend_from_slice(&data);
    body.push(b'}');
    Ok(body)
}
