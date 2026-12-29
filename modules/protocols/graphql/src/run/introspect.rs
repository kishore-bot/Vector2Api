//! `__schema` and `__type`, read from the type table of the schema. Types point at
//! each other without end, so the answer follows the document and stops at
//! `max_answer`.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::value::RawValue;

use super::project::{Lost, Writer};
use crate::plan::{Node, quoted};
use crate::schema::{Directive, Field, Input, Kind, Schema, TypeId, TypeRef};

#[derive(Clone, Copy)]
enum Item<'a> {
    Schema,
    Named(TypeId),
    /// A list or a non-null type.
    Wrapper(&'a TypeRef),
    Field(&'a Field),
    Input(&'a Input),
    Value(&'a str),
    Directive(&'a Directive),
}

enum Given<'a> {
    Null,
    Bool(bool),
    Text(Cow<'a, str>),
    One(Item<'a>),
    Many(Vec<Item<'a>>),
}

fn of(ty: &TypeRef) -> Item<'_> {
    match ty {
        TypeRef::Named(id) => Item::Named(*id),
        other => Item::Wrapper(other),
    }
}

fn text(value: &str) -> Given<'_> {
    Given::Text(Cow::Borrowed(value))
}

fn optional(value: &str) -> Given<'_> {
    if value.is_empty() { Given::Null } else { text(value) }
}

/// The name of the introspection type of an item.
fn type_name(item: Item<'_>) -> &'static str {
    match item {
        Item::Schema => "__Schema",
        Item::Named(_) | Item::Wrapper(_) => "__Type",
        Item::Field(_) => "__Field",
        Item::Input(_) => "__InputValue",
        Item::Value(_) => "__EnumValue",
        Item::Directive(_) => "__Directive",
    }
}

/// An empty object type is not valid GraphQL, so it is not listed.
fn listed(schema: &Schema, id: TypeId) -> bool {
    !matches!(&schema.get(id).kind, Kind::Object(fields) if fields.is_empty())
}

fn of_schema<'a>(schema: &'a Schema, name: &str) -> Given<'a> {
    match name {
        "types" => Given::Many((0..schema.types.len()).filter(|&id| listed(schema, id)).map(Item::Named).collect()),
        "queryType" => Given::One(Item::Named(schema.query)),
        "mutationType" => schema.mutation.map_or(Given::Null, |id| Given::One(Item::Named(id))),
        "subscriptionType" => schema.subscription.map_or(Given::Null, |id| Given::One(Item::Named(id))),
        "directives" => Given::Many(schema.directives.iter().map(Item::Directive).collect()),
        _ => Given::Null,
    }
}

fn of_named<'a>(schema: &'a Schema, id: TypeId, name: &str) -> Given<'a> {
    let one = schema.get(id);
    match (name, &one.kind) {
        ("kind", kind) => text(match kind {
            Kind::Scalar(_) => "SCALAR",
            Kind::Enum(_) => "ENUM",
            Kind::Object(_) => "OBJECT",
            Kind::Input(_) => "INPUT_OBJECT",
        }),
        ("name", _) => text(&one.name),
        ("description", Kind::Scalar(scalar)) => optional(scalar.about()),
        ("fields", Kind::Object(fields)) => Given::Many(fields.iter().map(Item::Field).collect()),
        ("interfaces", Kind::Object(_)) => Given::Many(Vec::new()),
        ("enumValues", Kind::Enum(values)) => Given::Many(values.iter().map(|one| Item::Value(one)).collect()),
        ("inputFields", Kind::Input(inputs)) => Given::Many(inputs.iter().map(Item::Input).collect()),
        ("isOneOf", Kind::Input(_)) => Given::Bool(false),
        _ => Given::Null,
    }
}

fn member<'a>(schema: &'a Schema, item: Item<'a>, name: &str) -> Given<'a> {
    match item {
        Item::Schema => of_schema(schema, name),
        Item::Named(id) => of_named(schema, id, name),
        Item::Wrapper(ty) => match (name, ty) {
            ("kind", TypeRef::List(_)) => text("LIST"),
            ("kind", _) => text("NON_NULL"),
            ("ofType", TypeRef::List(inner) | TypeRef::NonNull(inner)) => Given::One(of(inner)),
            _ => Given::Null,
        },
        Item::Field(field) => match name {
            "name" => text(&field.name),
            "description" => optional(&field.about),
            "args" => Given::Many(field.args.iter().map(Item::Input).collect()),
            "type" => Given::One(of(&field.ty)),
            "isDeprecated" => Given::Bool(false),
            _ => Given::Null,
        },
        Item::Input(input) => match name {
            "name" => text(&input.name),
            "type" => Given::One(of(&input.ty)),
            "defaultValue" => input.default.map_or(Given::Null, text),
            "isDeprecated" => Given::Bool(false),
            _ => Given::Null,
        },
        Item::Value(value) => match name {
            "name" => text(value),
            "isDeprecated" => Given::Bool(false),
            _ => Given::Null,
        },
        Item::Directive(directive) => match name {
            "name" => text(directive.name),
            "isRepeatable" => Given::Bool(false),
            "locations" => Given::Many(directive.locations.split(' ').map(Item::Value).collect()),
            "args" => Given::Many(directive.args.iter().map(Item::Input).collect()),
            _ => Given::Null,
        },
    }
}

impl<'a> Writer<'a> {
    fn item(&mut self, item: Item<'a>, node: &Node) -> Result<(), Lost> {
        // A location is a value of an enum: it has no fields below it.
        if node.children.is_empty()
            && let Item::Value(value) = item
        {
            self.text(&quoted(value));
            return Ok(());
        }
        self.text("{");
        let mut first = true;
        for child in node.children.iter().filter(|child| child.live) {
            self.room()?;
            self.key(&mut first, &child.key);
            if child.name == "__typename" {
                self.text(&quoted(type_name(item)));
                continue;
            }
            match member(self.schema, item, &child.name) {
                Given::Null => self.text("null"),
                Given::Bool(value) => self.text(if value { "true" } else { "false" }),
                Given::Text(value) => self.text(&quoted(&value)),
                Given::One(one) => self.item(one, child)?,
                Given::Many(items) => {
                    self.text("[");
                    for (at, one) in items.into_iter().enumerate() {
                        if at > 0 {
                            self.text(",");
                        }
                        self.room()?;
                        self.item(one, child)?;
                    }
                    self.text("]");
                }
            }
        }
        self.text("}");
        Ok(())
    }

    /// The root field `__schema` or `__type(name:)`.
    pub(super) fn introspect(&mut self, node: &Node) -> Result<(), Lost> {
        if node.name == "__schema" {
            return self.item(Item::Schema, node);
        }
        let args: HashMap<String, &RawValue> = serde_json::from_str(&node.args).unwrap_or_default();
        let name = args.get("name").and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
        let found = name.and_then(|name| self.schema.find(&name)).filter(|&id| listed(self.schema, id));
        match found {
            Some(id) => self.item(Item::Named(id), node),
            None => {
                self.text("null");
                Ok(())
            }
        }
    }
}
