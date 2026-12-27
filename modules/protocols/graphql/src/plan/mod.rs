//! One operation of a document against the schema, before any route runs: the
//! checks of GraphQL, the limits, and the fields with their arguments.

mod collect;
mod cost;
mod subscription;
mod values;

pub(crate) use collect::plan;
pub(crate) use values::quoted;

use crate::lang::OperationKind;
use crate::schema::TypeRef;

/// One field of the answer, with the fragments spread and equal fields merged.
#[derive(Debug, Clone)]
pub(crate) struct Node {
    /// The name in the answer: the alias or the field name.
    pub key: String,
    pub name: String,
    pub ty: TypeRef,
    /// The route of the field, a place in `Schema::operations`.
    pub operation: Option<usize>,
    /// The arguments as one JSON object, in the order of the schema.
    pub args: String,
    /// The value of a page argument.
    pub page: Option<u64>,
    /// False when `@skip` or `@include` took the field away. It was checked all
    /// the same.
    pub live: bool,
    pub children: Vec<Node>,
}

#[derive(Debug)]
pub(crate) struct Plan {
    pub kind: OperationKind,
    pub roots: Vec<Node>,
}
