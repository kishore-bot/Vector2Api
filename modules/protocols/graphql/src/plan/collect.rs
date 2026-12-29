//! The walk over the selections: fragments are spread, equal fields are merged,
//! and every field, alias and spread is counted while it is read, so a small
//! document cannot grow into a large one.

use std::collections::{HashMap, HashSet};

use serde_json::value::RawValue;

use super::values::Variables;
use super::{Node, Plan, cost, subscription};
use crate::lang::{
    Directive, Document, FieldSelection, Operation, OperationKind, Refusal, Selection,
};
use crate::schema::{Field, Kind, Scalar, Schema, TypeId, TypeRef};
use crate::settings::Config;

/// The deepest introspection. The usual query of a tool needs about 13.
const META_DEPTH: usize = 24;
/// The deepest nesting of selections with all fragments spread. An inline fragment
/// adds no depth of fields, so without this a document of them could fill the stack.
const MOST_NESTED: usize = 128;

struct Walk<'a> {
    schema: &'a Schema,
    config: &'a Config,
    document: &'a Document,
    variables: Variables<'a>,
    /// Fields and aliases so far.
    fields: usize,
    /// Every selection, also spreads, so that empty spreads are bounded too.
    seen: usize,
    /// The fragments that are being spread.
    open: Vec<&'a str>,
    /// How deep the walk is now.
    nested: usize,
}

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::Invalid(message.into())
}

fn too_large(message: impl Into<String>) -> Refusal {
    Refusal::TooLarge(message.into())
}

impl<'a> Walk<'a> {
    /// Whether `@include` and `@skip` keep a selection.
    fn kept(&mut self, directives: &[Directive]) -> Result<bool, Refusal> {
        let mut kept = true;
        for (at, one) in directives.iter().enumerate() {
            let include = match one.name.as_str() {
                "include" => true,
                "skip" => false,
                other => return Err(invalid(format!("there is no directive @{other} here"))),
            };
            if directives[..at].iter().any(|other| other.name == one.name) {
                return Err(invalid(format!("@{} is written twice", one.name)));
            }
            let [(name, value)] = one.args.as_slice() else {
                return Err(invalid(format!("@{} takes if: Boolean!", one.name)));
            };
            let boolean = self.schema.find(Scalar::Boolean.name()).unwrap_or_default();
            let ty = TypeRef::Named(boolean).non_null();
            let json = self.variables.literal(value, &ty, 0)?;
            if name != "if" {
                return Err(invalid(format!("@{} takes if: Boolean!", one.name)));
            }
            kept &= (json.as_deref() == Some("true")) == include;
        }
        Ok(kept)
    }

    fn selections(
        &mut self,
        parent: TypeId,
        selections: &'a [Selection],
        live: bool,
        depth: usize,
        meta: bool,
        out: &mut Vec<Node>,
    ) -> Result<(), Refusal> {
        self.nested += 1;
        if self.nested > MOST_NESTED {
            return Err(too_large(format!("the document nests deeper than {MOST_NESTED}")));
        }
        for selection in selections {
            self.seen += 1;
            if self.seen > self.config.max_fields.saturating_mul(4) {
                return Err(too_large(format!("the document has more than {} fields", self.config.max_fields)));
            }
            match selection {
                Selection::Field(field) => {
                    let live = self.kept(&field.directives)? && live;
                    self.field(parent, field, live, depth, meta, out)?;
                }
                Selection::Inline { on, directives, selections } => {
                    let live = self.kept(directives)? && live;
                    if let Some(on) = on {
                        self.same_type(parent, on)?;
                    }
                    self.selections(parent, selections, live, depth, meta, out)?;
                }
                Selection::Spread { name, directives } => {
                    let live = self.kept(directives)? && live;
                    let fragment = self.document.fragment(name);
                    let fragment = fragment.ok_or_else(|| invalid(format!("there is no fragment {name}")))?;
                    if self.open.contains(&fragment.name.as_str()) {
                        return Err(invalid(format!("the fragment {name} spreads itself")));
                    }
                    self.same_type(parent, &fragment.on)?;
                    self.open.push(&fragment.name);
                    self.selections(parent, &fragment.selections, live, depth, meta, out)?;
                    self.open.pop();
                }
            }
        }
        // After an error the whole walk ends, so it is taken back only here.
        self.nested -= 1;
        Ok(())
    }

    /// The schema has no interfaces and no unions, so a fragment fits one type.
    fn same_type(&self, parent: TypeId, on: &str) -> Result<(), Refusal> {
        match self.schema.find(on) == Some(parent) {
            true => Ok(()),
            false => Err(invalid(format!("a fragment on {on} does not fit {}", self.schema.get(parent).name))),
        }
    }

    fn field(
        &mut self,
        parent: TypeId,
        selection: &'a FieldSelection,
        live: bool,
        depth: usize,
        meta: bool,
        out: &mut Vec<Node>,
    ) -> Result<(), Refusal> {
        let schema = self.schema;
        self.fields += 1;
        if self.fields > self.config.max_fields {
            return Err(too_large(format!("the document has more than {} fields", self.config.max_fields)));
        }
        let name = selection.name.as_str();
        let key = selection.alias.as_deref().unwrap_or(name);
        let typename = (name == "__typename").then(|| Field {
            name: name.into(),
            about: String::new(),
            ty: TypeRef::Named(schema.find(Scalar::String.name()).unwrap_or_default()).non_null(),
            args: Vec::new(),
            operation: None,
        });
        let root = (parent == schema.query).then(|| schema.roots.iter().find(|one| one.name == name)).flatten();
        if root.is_some() && !self.config.introspects() {
            return Err(invalid("introspection is off"));
        }
        let meta = meta || root.is_some();
        let found = typename.as_ref().or(root).or_else(|| schema.fields(parent).iter().find(|one| one.name == name));
        let parent_name = &schema.get(parent).name;
        let field = found.ok_or_else(|| invalid(format!("there is no field {name} on {parent_name}")))?;
        let depth = depth + 1;
        let deepest = if meta { META_DEPTH } else { self.config.max_depth };
        if depth > deepest {
            return Err(too_large(format!("the document is deeper than {deepest}")));
        }
        let inner = field.ty.named();
        let object = matches!(schema.get(inner).kind, Kind::Object(_));
        if object == selection.selections.is_empty() {
            let said = if object { "needs fields below it" } else { "has no fields below it" };
            return Err(invalid(format!("{name} {said}")));
        }
        let args = self.variables.object(&field.args, &selection.args, 0)?;
        // A fragment spread at many places writes its values each time.
        self.variables.spend(args.len())?;
        let page = self.page(field, &args);
        let at = match out.iter().position(|one| one.key == key) {
            Some(at) if out[at].name == name && out[at].args == args => {
                out[at].live |= live;
                at
            }
            Some(_) => {
                return Err(invalid(format!("{key} stands for two different fields. Give one of them another alias")));
            }
            None => {
                out.push(Node {
                    key: key.into(),
                    name: name.into(),
                    ty: field.ty.clone(),
                    operation: field.operation,
                    args,
                    page,
                    live,
                    children: Vec::new(),
                });
                out.len() - 1
            }
        };
        if object {
            let mut children = std::mem::take(&mut out[at].children);
            self.selections(inner, &selection.selections, live, depth, meta, &mut children)?;
            out[at].children = children;
        }
        Ok(())
    }

    /// The size of a page, from the arguments as JSON.
    fn page(&self, field: &Field, args: &str) -> Option<u64> {
        let named = |name: &str| self.config.page_arguments.iter().any(|one| one == name);
        if !field.args.iter().any(|one| named(&one.name)) {
            return None;
        }
        let args: HashMap<String, &RawValue> = serde_json::from_str(args).ok()?;
        let sizes = args.iter().filter(|(name, _)| named(name));
        sizes.filter_map(|(_, value)| value.get().parse::<u64>().ok()).max()
    }
}

/// The fragments that some operation can reach. No recursion: this runs before any
/// limit of nesting.
fn reached(document: &Document) -> HashSet<&str> {
    let mut found = HashSet::new();
    let mut open: Vec<&Selection> = document.operations.iter().flat_map(|one| &one.selections).collect();
    while let Some(selection) = open.pop() {
        match selection {
            Selection::Field(field) => open.extend(&field.selections),
            Selection::Inline { selections, .. } => open.extend(selections),
            Selection::Spread { name, .. } => {
                if let Some(fragment) = document.fragment(name)
                    && found.insert(name.as_str())
                {
                    open.extend(&fragment.selections);
                }
            }
        }
    }
    found
}

fn choose<'a>(document: &'a Document, name: Option<&str>) -> Result<&'a Operation, Refusal> {
    match (name, document.operations.as_slice()) {
        (None, [only]) => Ok(only),
        (None, _) => Err(invalid("the document has several operations. Say which with operationName")),
        (Some(name), all) => all
            .iter()
            .find(|one| one.name.as_deref() == Some(name))
            .ok_or_else(|| invalid("the document has no operation of this operationName")),
    }
}

/// The plan of one operation. Nothing is run: a refusal means no route was asked.
pub(crate) fn plan(
    schema: &Schema,
    config: &Config,
    document: &Document,
    name: Option<&str>,
    given: &HashMap<String, Box<RawValue>>,
) -> Result<Plan, Refusal> {
    if document.fragments.len() > config.max_fragments {
        return Err(too_large(format!("the document has more than {} fragments", config.max_fragments)));
    }
    let operation = choose(document, name)?;
    let parent = match operation.kind {
        OperationKind::Query => schema.query,
        OperationKind::Mutation => schema.mutation.ok_or_else(|| invalid("the app has no mutations"))?,
        OperationKind::Subscription => schema.subscription.ok_or_else(|| invalid("the app has no subscriptions"))?,
    };
    let found = reached(document);
    if let Some(unused) = document.fragments.iter().find(|one| !found.contains(one.name.as_str())) {
        return Err(invalid(format!("the fragment {} is not used", unused.name)));
    }
    let variables = Variables::new(schema, &operation.variables, given, config.max_body().saturating_mul(4))?;
    let mut walk = Walk { schema, config, document, variables, fields: 0, seen: 0, open: Vec::new(), nested: 0 };
    let mut roots = Vec::new();
    walk.selections(parent, &operation.selections, true, 0, false, &mut roots)?;
    if let Some(unused) = walk.variables.unused() {
        return Err(invalid(format!("the variable ${unused} is not used")));
    }
    if operation.kind == OperationKind::Subscription {
        subscription::one_root(&roots)?;
    }
    cost::check(&roots, config)?;
    Ok(Plan { kind: operation.kind, roots })
}
