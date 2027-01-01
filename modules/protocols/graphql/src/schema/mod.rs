//! The GraphQL schema of the app: a table of named types. It is made once at the
//! start and only read after that.

mod build;
pub(crate) mod meta;
mod shape;

use std::collections::HashMap;
use std::fmt;

pub(crate) use build::{Route, build};

pub(crate) type TypeId = usize;

/// The use of a type: `Named`, `[T]` or `T!`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TypeRef {
    Named(TypeId),
    List(Box<TypeRef>),
    NonNull(Box<TypeRef>),
}

impl Schema {
    /// When no field is public, the route to ask about a caller without a login.
    pub(crate) fn login_route(&self) -> Option<i64> {
        let closed = !self.operations.iter().any(|one| one.public);
        self.operations.first().filter(|_| closed).map(|one| one.route)
    }
}

impl TypeRef {
    pub(crate) fn named(&self) -> TypeId {
        match self {
            Self::Named(id) => *id,
            Self::List(inner) | Self::NonNull(inner) => inner.named(),
        }
    }

    pub(crate) fn non_null(self) -> Self {
        Self::NonNull(Box::new(self))
    }

    pub(crate) fn list(self) -> Self {
        Self::List(Box::new(self))
    }

    pub(crate) fn has_list(&self) -> bool {
        match self {
            Self::Named(_) => false,
            Self::List(_) => true,
            Self::NonNull(inner) => inner.has_list(),
        }
    }
}

/// The scalars: the five of GraphQL that are used, and our own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scalar {
    Boolean,
    Int,
    Float,
    String,
    Long,
    Decimal,
    Date,
    DateTime,
    Time,
    Duration,
    Uuid,
    Base64,
    Json,
}

impl Scalar {
    pub(crate) const ALL: [Self; 13] = [
        Self::Boolean, Self::Int, Self::Float, Self::String, Self::Long, Self::Decimal, Self::Date,
        Self::DateTime, Self::Time, Self::Duration, Self::Uuid, Self::Base64, Self::Json,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Boolean => "Boolean",
            Self::Int => "Int",
            Self::Float => "Float",
            Self::String => "String",
            Self::Long => "Long",
            Self::Decimal => "Decimal",
            Self::Date => "Date",
            Self::DateTime => "DateTime",
            Self::Time => "Time",
            Self::Duration => "Duration",
            Self::Uuid => "UUID",
            Self::Base64 => "Base64",
            Self::Json => "JSON",
        }
    }

    /// Part of every GraphQL schema, so it is not written in the file.
    pub(crate) fn built_in(self) -> bool {
        matches!(self, Self::Boolean | Self::Int | Self::Float | Self::String)
    }

    pub(crate) fn about(self) -> &'static str {
        match self {
            Self::Long => "A whole number of 64 bits. Sent as a number or a text of digits.",
            Self::Decimal => "A decimal number as a text, so no digit is lost.",
            Self::Date => "A date, such as 2026-12-20.",
            Self::DateTime => "RFC 3339 with an offset, such as 2026-12-20T10:00:00Z.",
            Self::Time => "A time of day without a zone, such as 14:30:00.",
            Self::Duration => "An ISO 8601 duration without months, such as PT1H30M.",
            Self::Uuid => "A UUID as a text.",
            Self::Base64 => "Bytes as base64url text.",
            Self::Json => "Any JSON value.",
            _ => "",
        }
    }
}

/// An argument of a field, or a field of an input type.
#[derive(Debug, Clone)]
pub(crate) struct Input {
    pub name: String,
    pub ty: TypeRef,
    /// The default as GraphQL text, only in the introspection types.
    pub default: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub name: String,
    pub about: String,
    pub ty: TypeRef,
    pub args: Vec<Input>,
    /// The route that the field runs: a place in [`Schema::operations`].
    pub operation: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Scalar(Scalar),
    Enum(Vec<String>),
    Object(Vec<Field>),
    Input(Vec<Input>),
}

#[derive(Debug, Clone)]
pub(crate) struct Type {
    pub name: String,
    pub kind: Kind,
}

/// What a route field needs to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Operation {
    /// The number for `engine.call/1`.
    pub route: i64,
    /// The route is served with GET, so a GET document may run it.
    pub get: bool,
    /// No login is needed.
    pub public: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Schema {
    pub types: Vec<Type>,
    pub names: HashMap<String, TypeId>,
    pub operations: Vec<Operation>,
    pub query: TypeId,
    pub mutation: Option<TypeId>,
    pub subscription: Option<TypeId>,
    /// The types before this number are those of GraphQL itself.
    pub own: TypeId,
    /// `__schema` and `__type`, which no list of fields shows.
    pub roots: Vec<Field>,
    pub directives: Vec<Directive>,
}

/// A directive of GraphQL, for introspection.
#[derive(Debug, Clone)]
pub(crate) struct Directive {
    pub name: &'static str,
    pub locations: &'static str,
    pub args: Vec<Input>,
}

impl Schema {
    pub(crate) fn get(&self, id: TypeId) -> &Type {
        &self.types[id]
    }

    pub(crate) fn find(&self, name: &str) -> Option<TypeId> {
        self.names.get(name).copied()
    }

    pub(crate) fn fields(&self, id: TypeId) -> &[Field] {
        match &self.types[id].kind {
            Kind::Object(fields) => fields,
            _ => &[],
        }
    }

    pub(crate) fn add(&mut self, name: &str, kind: Kind) -> Result<TypeId, std::string::String> {
        let id = self.types.len();
        if self.names.insert(name.to_owned(), id).is_some() {
            return Err(format!("two types would be named {name} in GraphQL. Rename a handler or a field"));
        }
        self.types.push(Type { name: name.to_owned(), kind });
        Ok(id)
    }

    /// Takes back the types from `len` on, of a route that was left out.
    pub(crate) fn forget(&mut self, len: usize) {
        for gone in self.types.drain(len..) {
            self.names.remove(&gone.name);
        }
    }

    /// A type as GraphQL writes it, such as `[Order!]`.
    pub(crate) fn written<'a>(&'a self, ty: &'a TypeRef) -> Written<'a> {
        Written(self, ty)
    }
}

pub(crate) struct Written<'a>(&'a Schema, &'a TypeRef);

impl fmt::Display for Written<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.1 {
            TypeRef::Named(id) => f.write_str(&self.0.get(*id).name),
            TypeRef::List(inner) => write!(f, "[{}]", Written(self.0, inner)),
            TypeRef::NonNull(inner) => write!(f, "{}!", Written(self.0, inner)),
        }
    }
}

/// Whether this is a GraphQL name that an app may use. `__` belongs to GraphQL.
pub(crate) fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && !name.starts_with("__")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
