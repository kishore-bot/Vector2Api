//! The schema as SDL, for `vector2 graphql schema`.

use std::fmt::Write;

use crate::schema::{Field, Kind, Schema, Type};

fn about(out: &mut String, text: &str, indent: &str) {
    if text.is_empty() {
        return;
    }
    let _ = writeln!(out, "{indent}\"\"\"");
    for line in text.replace("\"\"\"", "\\\"\"\"").lines() {
        let _ = match line.is_empty() {
            true => writeln!(out),
            false => writeln!(out, "{indent}{line}"),
        };
    }
    let _ = writeln!(out, "{indent}\"\"\"");
}

fn field(schema: &Schema, out: &mut String, one: &Field) {
    about(out, &one.about, "  ");
    let args: Vec<String> =
        one.args.iter().map(|arg| format!("{}: {}", arg.name, schema.written(&arg.ty))).collect();
    let args = if args.is_empty() { String::new() } else { format!("({})", args.join(", ")) };
    let _ = writeln!(out, "  {}{args}: {}", one.name, schema.written(&one.ty));
}

fn named(schema: &Schema, out: &mut String, one: &Type) {
    let name = &one.name;
    match &one.kind {
        Kind::Scalar(scalar) if !scalar.built_in() => {
            about(out, scalar.about(), "");
            let _ = writeln!(out, "scalar {name}\n");
        }
        Kind::Scalar(_) => {}
        Kind::Enum(values) => {
            let _ = writeln!(out, "enum {name} {{\n  {}\n}}\n", values.join("\n  "));
        }
        Kind::Object(fields) if !fields.is_empty() => {
            let _ = writeln!(out, "type {name} {{");
            fields.iter().for_each(|one| field(schema, out, one));
            out.push_str("}\n\n");
        }
        Kind::Object(_) => {}
        Kind::Input(inputs) => {
            let _ = writeln!(out, "input {name} {{");
            for input in inputs {
                let _ = writeln!(out, "  {}: {}", input.name, schema.written(&input.ty));
            }
            out.push_str("}\n\n");
        }
    }
}

/// The whole schema, without the types of GraphQL itself.
pub(crate) fn write(schema: &Schema) -> String {
    let mut out = String::from("# Written by vector2 graphql schema. Do not edit.\n\n");
    let used = |id: usize| {
        let uses = |one: &Field| one.ty.named() == id || one.args.iter().any(|arg| arg.ty.named() == id);
        schema.types[schema.own..].iter().any(|one| match &one.kind {
            Kind::Object(fields) => fields.iter().any(uses),
            Kind::Input(inputs) => inputs.iter().any(|input| input.ty.named() == id),
            _ => false,
        })
    };
    for (id, one) in schema.types.iter().enumerate() {
        match &one.kind {
            Kind::Scalar(_) if used(id) => named(schema, &mut out, one),
            _ if id >= schema.own => named(schema, &mut out, one),
            _ => {}
        }
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}
