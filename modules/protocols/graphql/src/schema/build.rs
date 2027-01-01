//! The schema from the routes of the app. A `@stream` route is a field of
//! `Subscription`, a read a field of `Query`, every other route of `Mutation`. Root fields are nullable, so one refused
//! route does not take the answers of the others with it.

use std::collections::HashMap;

use serde_json::Value as Json;

use super::shape::{Read, Refused, below, field_name, type_prefix};
use super::{Field, Input, Kind, Operation, Scalar, Schema, TypeRef, is_name, meta};

/// The most routes of one schema.
const MAX_ROUTES: usize = 1024;
/// The most named types.
const MAX_TYPES: usize = 8192;

/// One route as `engine.routes/1` gives it.
#[derive(Debug, Clone)]
pub(crate) struct Route {
    pub number: i64,
    pub name: String,
    pub method: String,
    pub read: bool,
    pub stream: bool,
    pub public: bool,
    pub about: String,
    pub input: String,
    pub output: Option<String>,
}

fn parsed(text: &str) -> Result<Json, String> {
    serde_json::from_str(text).map_err(|_| "engine.routes/1 gave a schema that is no JSON".to_owned())
}

/// The arguments and the type of the answer of one route.
fn types(schema: &mut Schema, route: &Route, field: &str) -> Result<(Vec<Input>, TypeRef), Refused> {
    let prefix = type_prefix(field);
    let input = parsed(&route.input).map_err(Refused::Clash)?;
    let mut args = Vec::new();
    let required = input.get("required").and_then(Json::as_array);
    for (name, value) in input.get("properties").and_then(Json::as_object).into_iter().flatten() {
        if !is_name(name) {
            return Err(Refused::CannotBeSaid);
        }
        let mut read = Read { schema: &mut *schema, input: true };
        let (ty, nullable) = read.ty(value, &below(&prefix, name), 0)?;
        let needed = required.is_some_and(|all| all.iter().any(|one| one.as_str() == Some(name)));
        let ty = if needed && !nullable { ty.non_null() } else { ty };
        args.push(Input { name: name.clone(), ty, default: None });
    }
    // No schema: `-> None` or an answer that is not described. Any JSON fits.
    let output = match &route.output {
        None => TypeRef::Named(schema.find(Scalar::Json.name()).unwrap_or_default()),
        Some(text) => {
            let json = parsed(text).map_err(Refused::Clash)?;
            Read { schema, input: false }.ty(&json, &prefix, 0)?.0
        }
    };
    Ok((args, output))
}

/// The schema of the routes, and the names of the routes that were left out.
pub(crate) fn build(routes: &[Route]) -> Result<(Schema, Vec<String>), String> {
    if routes.len() > MAX_ROUTES {
        return Err(format!("GraphQL takes {MAX_ROUTES} routes at most"));
    }
    let mut schema = Schema::default();
    for scalar in Scalar::ALL {
        schema.add(scalar.name(), Kind::Scalar(scalar))?;
    }
    meta::add(&mut schema)?;
    schema.own = schema.types.len();
    schema.query = schema.add("Query", Kind::Object(Vec::new()))?;
    let mutation = schema.add("Mutation", Kind::Object(Vec::new()))?;
    let subscription = schema.add("Subscription", Kind::Object(Vec::new()))?;
    let mut seen: HashMap<String, &str> = HashMap::new();
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let mut streams = Vec::new();
    let mut left_out = Vec::new();
    for route in routes {
        let name = field_name(&route.name);
        if !is_name(&name) {
            left_out.push(route.name.clone());
            continue;
        }
        if let Some(other) = seen.insert(name.clone(), &route.name) {
            return Err(format!("{other} and {} are both the field {name} in GraphQL. Rename one", route.name));
        }
        let before = schema.types.len();
        let (args, ty) = match types(&mut schema, route, &name) {
            Ok(found) => found,
            Err(Refused::Clash(why)) => return Err(why),
            Err(Refused::CannotBeSaid) => {
                schema.forget(before);
                left_out.push(route.name.clone());
                continue;
            }
        };
        if schema.types.len() > MAX_TYPES {
            return Err(format!("the types of the app need more than {MAX_TYPES} GraphQL types"));
        }
        let operation = Some(schema.operations.len());
        schema.operations.push(Operation { route: route.number, get: route.method == "GET", public: route.public });
        let field = Field { name, about: route.about.clone(), ty, args, operation };
        match (route.stream, route.read) {
            (true, _) => streams.push(field),
            (false, true) => reads.push(field),
            (false, false) => writes.push(field),
        }
    }
    if reads.is_empty() {
        // An object type needs a field.
        reads.push(Field {
            name: "_empty".into(),
            about: "The app has no reads. Always null.".into(),
            ty: TypeRef::Named(schema.find(Scalar::Boolean.name()).unwrap_or_default()),
            args: Vec::new(),
            operation: None,
        });
    }
    schema.mutation = (!writes.is_empty()).then_some(mutation);
    schema.subscription = (!streams.is_empty()).then_some(subscription);
    schema.types[schema.query].kind = Kind::Object(reads);
    schema.types[mutation].kind = Kind::Object(writes);
    schema.types[subscription].kind = Kind::Object(streams);
    Ok((schema, left_out))
}
