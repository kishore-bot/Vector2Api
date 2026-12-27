//! The language of documents (GraphQL, September 2025): only what a client sends,
//! operations and fragments.

mod lexer;
mod parser;
mod strings;

pub(crate) use parser::parse;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperationKind {
    Query,
    Mutation,
    Subscription,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Variable(String),
    /// The digits as they were written, so none is lost.
    Int(String),
    Float(String),
    Text(String),
    Bool(bool),
    Null,
    Enum(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NameType {
    Named(String),
    List(Box<NameType>),
    NonNull(Box<NameType>),
}

#[derive(Debug, Clone)]
pub(crate) struct VariableDefinition {
    pub name: String,
    pub ty: NameType,
    pub default: Option<Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct Directive {
    pub name: String,
    pub args: Vec<(String, Value)>,
}

#[derive(Debug, Clone)]
pub(crate) struct FieldSelection {
    pub alias: Option<String>,
    pub name: String,
    pub args: Vec<(String, Value)>,
    pub directives: Vec<Directive>,
    pub selections: Vec<Selection>,
}

#[derive(Debug, Clone)]
pub(crate) enum Selection {
    Field(FieldSelection),
    Spread { name: String, directives: Vec<Directive> },
    Inline { on: Option<String>, directives: Vec<Directive>, selections: Vec<Selection> },
}

#[derive(Debug, Clone)]
pub(crate) struct Operation {
    pub kind: OperationKind,
    pub name: Option<String>,
    pub variables: Vec<VariableDefinition>,
    pub selections: Vec<Selection>,
}

#[derive(Debug, Clone)]
pub(crate) struct Fragment {
    pub name: String,
    pub on: String,
    pub selections: Vec<Selection>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Document {
    pub operations: Vec<Operation>,
    pub fragments: Vec<Fragment>,
}

impl Document {
    pub(crate) fn fragment(&self, name: &str) -> Option<&Fragment> {
        self.fragments.iter().find(|one| one.name == name)
    }
}

/// Why a document is refused before any work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// It does not fit the language or the schema.
    Invalid(String),
    /// It is over a limit of the settings.
    TooLarge(String),
}
