//! One value that a route takes from its path, query, headers or cookies.

use http::HeaderName;
use v2_schema::{Fault, Field, Place, Problem, Type, Value};

/// Where a parameter is read. A path value takes `Query` too: it is not looked up.
#[derive(Debug, Clone)]
pub enum Origin {
    Query,
    /// Looked up by `HeaderName`; the `name` of the parameter is what is shown.
    Header(HeaderName),
    /// By the exact name of the cookie.
    Cookie,
    /// The fields of a filter class, each a value of the query. Together they
    /// are one argument.
    Group(Box<[Param]>),
}

#[derive(Debug, Clone)]
pub struct Param {
    pub(crate) name: Box<str>,
    pub(crate) ty: Type,
    pub(crate) default: Option<Value>,
    pub(crate) origin: Origin,
}

impl Param {
    pub fn ty(&self) -> &Type {
        &self.ty
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    /// Whether the request has to bring it.
    pub fn required(&self) -> bool {
        self.default.is_none()
    }

    /// `ty` is a single value, or a list of single values.
    pub fn new(name: &str, ty: Type) -> Self {
        Self { name: name.into(), ty, default: None, origin: Origin::Query }
    }

    /// An integer from `min` to `max`, written without leading zeros.
    pub fn int(name: &str, min: i64, max: i64) -> Self {
        Self::new(name, Type::Int { min, max })
    }

    /// UTF-8 text of at most `max_len` characters.
    pub fn text(name: &str, max_len: usize) -> Self {
        let min_len = 0;
        Self::new(name, Type::Text { min_len, max_len, rule: None })
    }

    /// Makes the parameter optional. Without a default it is required.
    pub fn or(mut self, default: Value) -> Self {
        self.default = Some(default);
        self
    }

    /// Read from the header `name`. None when no header can have this name.
    #[must_use]
    pub fn header(mut self, name: &str) -> Option<Self> {
        self.origin = Origin::Header(HeaderName::from_bytes(name.as_bytes()).ok()?);
        self.name = name.into();
        Some(self)
    }

    #[must_use]
    pub fn cookie(mut self, name: &str) -> Self {
        self.origin = Origin::Cookie;
        self.name = name.into();
        self
    }

    /// A filter class: `fields` of an object, read from the query one by one.
    pub fn group(name: &str, fields: &[Field]) -> Self {
        let member = |field: &Field| {
            let one = Self::new(&field.name, field.ty.clone());
            match field.required {
                true => one,
                // Left out, so the default of the class counts.
                false => one.or(Value::Null),
            }
        };
        let members = fields.iter().map(member).collect();
        let origin = Origin::Group(members);
        Self { name: name.into(), ty: Type::Object(fields.to_vec()), default: None, origin }
    }

    pub fn parse(&self, place: Place, text: &str) -> Result<Value, Problem> {
        self.ty
            .parse_text(text)
            .map_err(|fault| Problem::new(place, self.name.to_string(), fault))
    }

    /// The problem of this parameter as a whole.
    pub(crate) fn problem(&self, place: Place, rule: &'static str, message: &str) -> Problem {
        Problem::new(place, self.name.to_string(), Fault::new(rule, message))
    }
}
