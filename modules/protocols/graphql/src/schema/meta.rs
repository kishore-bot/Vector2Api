//! The types of introspection, as the specification (September 2025) lists them.

use super::{Directive, Field, Input, Kind, Scalar, Schema, TypeRef};

const ENUMS: [(&str, &str); 2] = [
    ("__TypeKind", "SCALAR OBJECT INTERFACE UNION ENUM INPUT_OBJECT LIST NON_NULL"),
    (
        "__DirectiveLocation",
        "QUERY MUTATION SUBSCRIPTION FIELD FRAGMENT_DEFINITION FRAGMENT_SPREAD INLINE_FRAGMENT \
         VARIABLE_DEFINITION SCHEMA SCALAR OBJECT FIELD_DEFINITION ARGUMENT_DEFINITION INTERFACE UNION ENUM \
         ENUM_VALUE INPUT_OBJECT INPUT_FIELD_DEFINITION",
    ),
];

/// `name Type`, one field each; `+` marks `(includeDeprecated: Boolean = false)`.
const OBJECTS: [(&str, &[&str]); 6] = [
    (
        "__Schema",
        &[
            "description String", "types [__Type!]!", "queryType __Type!", "mutationType __Type",
            "subscriptionType __Type", "directives [__Directive!]!",
        ],
    ),
    (
        "__Type",
        &[
            "kind __TypeKind!", "name String", "description String", "specifiedByURL String",
            "fields [__Field!] +", "interfaces [__Type!]", "possibleTypes [__Type!]",
            "enumValues [__EnumValue!] +", "inputFields [__InputValue!] +", "ofType __Type", "isOneOf Boolean",
        ],
    ),
    (
        "__Field",
        &[
            "name String!", "description String", "args [__InputValue!]! +", "type __Type!",
            "isDeprecated Boolean!", "deprecationReason String",
        ],
    ),
    (
        "__InputValue",
        &[
            "name String!", "description String", "type __Type!", "defaultValue String",
            "isDeprecated Boolean!", "deprecationReason String",
        ],
    ),
    ("__EnumValue", &["name String!", "description String", "isDeprecated Boolean!", "deprecationReason String"]),
    (
        "__Directive",
        &[
            "name String!", "description String", "isRepeatable Boolean!",
            "locations [__DirectiveLocation!]!", "args [__InputValue!]! +",
        ],
    ),
];

/// The built-in directives: name, locations, and `name Type` of their argument.
const DIRECTIVES: [(&str, &str, &str, Option<&str>); 5] = [
    ("include", "FIELD FRAGMENT_SPREAD INLINE_FRAGMENT", "if Boolean!", None),
    ("skip", "FIELD FRAGMENT_SPREAD INLINE_FRAGMENT", "if Boolean!", None),
    (
        "deprecated",
        "FIELD_DEFINITION ARGUMENT_DEFINITION INPUT_FIELD_DEFINITION ENUM_VALUE",
        "reason String!",
        Some("\"No longer supported\""),
    ),
    ("specifiedBy", "SCALAR", "url String!", None),
    ("oneOf", "INPUT_OBJECT", "", None),
];

/// A type written as `[Name!]!`.
fn type_of(schema: &Schema, text: &str) -> Result<TypeRef, String> {
    if let Some(inner) = text.strip_suffix('!') {
        return Ok(type_of(schema, inner)?.non_null());
    }
    if let Some(inner) = text.strip_prefix('[').and_then(|text| text.strip_suffix(']')) {
        return Ok(type_of(schema, inner)?.list());
    }
    schema.find(text).map(TypeRef::Named).ok_or_else(|| format!("no type {text}"))
}

fn field(name: &str, ty: TypeRef, args: Vec<Input>) -> Field {
    Field { name: name.into(), about: String::new(), ty, args, operation: None }
}

pub(super) fn add(schema: &mut Schema) -> Result<(), String> {
    for (name, values) in ENUMS {
        schema.add(name, Kind::Enum(values.split_whitespace().map(String::from).collect()))?;
    }
    for (name, _) in OBJECTS {
        schema.add(name, Kind::Object(Vec::new()))?;
    }
    let boolean = type_of(schema, Scalar::Boolean.name())?;
    let deprecated = Input { name: "includeDeprecated".into(), ty: boolean, default: Some("false") };
    for (name, lines) in OBJECTS {
        let mut fields = Vec::with_capacity(lines.len());
        for line in lines {
            let mut words = line.split(' ');
            let (Some(one), Some(ty)) = (words.next(), words.next()) else { continue };
            let args = words.next().map_or_else(Vec::new, |_| vec![deprecated.clone()]);
            fields.push(field(one, type_of(schema, ty)?, args));
        }
        let id = schema.find(name).unwrap_or_default();
        schema.types[id].kind = Kind::Object(fields);
    }
    let text = type_of(schema, "String!")?;
    let name = Input { name: "name".into(), ty: text, default: None };
    schema.roots = vec![
        field("__schema", type_of(schema, "__Schema!")?, Vec::new()),
        field("__type", type_of(schema, "__Type")?, vec![name]),
    ];
    for (name, locations, arg, default) in DIRECTIVES {
        let mut args = Vec::new();
        if let Some((arg, ty)) = arg.split_once(' ') {
            args.push(Input { name: arg.into(), ty: type_of(schema, ty)?, default });
        }
        schema.directives.push(Directive { name, locations, args });
    }
    Ok(())
}
