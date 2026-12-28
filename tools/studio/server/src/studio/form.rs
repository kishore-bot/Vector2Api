//! The form of one route, made from its input schema. A field is named
//! `place.name`; the fields of an object body are `body.name`.

use v2_studio_format::{Choice, Field, In, Route, Schema};

use super::html::Html;
use super::sample_body::sample;
use crate::features::names::route_id;

/// What a schema says about a value, in words.
fn rules(schema: &Schema) -> String {
    fn range<T: std::fmt::Display>(name: &str, min: Option<T>, max: Option<T>) -> String {
        match (min, max) {
            (Some(a), Some(b)) => format!("{name} {a} to {b}"),
            (Some(a), None) => format!("{name} from {a}"),
            (None, Some(b)) => format!("{name} up to {b}"),
            (None, None) => name.to_string(),
        }
    }
    match schema {
        Schema::Bool => "yes or no".into(),
        Schema::Int { min, max } => range("whole number", *min, *max),
        Schema::Float { min, max } => range("number", *min, *max),
        Schema::Text {
            min_len,
            max_len,
            rule,
        } => match rule {
            Some(rule) => rule.clone(),
            None => range("text, characters", *min_len, *max_len),
        },
        Schema::Choice { .. } => "one of the list".into(),
        Schema::Date => "date, 2026-12-20".into(),
        Schema::DateTime => "date and time, 2026-12-20T10:00:00Z".into(),
        Schema::Time => "time of day, 14:30:00".into(),
        Schema::Duration => "duration, PT1H30M".into(),
        Schema::Uuid => "UUID".into(),
        Schema::Decimal => "decimal number".into(),
        Schema::List { .. } => "list, as JSON".into(),
        Schema::Object { .. } => "object, as JSON".into(),
        Schema::Nullable { of } => format!("{} or null", rules(of)),
        Schema::Union { .. } | Schema::Unknown => "JSON".into(),
    }
}

fn inner(schema: &Schema) -> &Schema {
    match schema {
        Schema::Nullable { of } => inner(of),
        other => other,
    }
}

fn option(html: &mut Html, value: &str, label: &str) {
    html.raw("<option")
        .attr("value", value)
        .raw(">")
        .text(label)
        .raw("</option>");
}

fn control(html: &mut Html, id: &str, name: &str, schema: &Schema, required: bool) {
    let label = format!("{name}{}", if required { " (required)" } else { "" });
    html.raw("<div class=\"field\"><label")
        .attr("for", id)
        .raw(">")
        .text(&label);
    html.raw("</label><span class=\"hint\"")
        .attr("id", &format!("{id}-hint"))
        .raw(">");
    html.text(&rules(schema)).raw("</span>");
    let common = |html: &mut Html| {
        html.attr("id", id)
            .attr("name", name)
            .attr("aria-describedby", &format!("{id}-hint"));
        if required {
            html.raw(" aria-required=\"true\"");
        }
    };
    match inner(schema) {
        Schema::Bool => {
            html.raw("<select");
            common(html);
            html.raw(">");
            option(html, "", "not set");
            option(html, "true", "true");
            option(html, "false", "false");
            html.raw("</select>");
        }
        Schema::Choice { values } => {
            html.raw("<select");
            common(html);
            html.raw(">");
            option(html, "", "not set");
            for value in values {
                let text = match value {
                    Choice::Int(number) => number.to_string(),
                    Choice::Text(text) => text.clone(),
                };
                option(html, &text, &text);
            }
            html.raw("</select>");
        }
        Schema::List { .. } | Schema::Object { .. } | Schema::Union { .. } | Schema::Unknown => {
            html.raw("<textarea rows=\"5\" spellcheck=\"false\"");
            common(html);
            html.raw(">");
            if required {
                html.text(&sample(schema).to_string());
            }
            html.raw("</textarea>");
        }
        other => {
            html.raw("<input type=\"text\" autocomplete=\"off\" spellcheck=\"false\"");
            common(html);
            if matches!(other, Schema::Int { .. } | Schema::Float { .. }) {
                html.raw(" inputmode=\"decimal\"");
            }
            html.raw(">");
        }
    }
    html.raw("</div>");
}

/// The fields of an object body, or the body as one field.
pub fn body_fields(schema: &Schema) -> Option<&[Field]> {
    match schema {
        Schema::Object { fields } => Some(fields),
        _ => None,
    }
}

pub fn form(route: &Route, identities: &[String], url: &str, can_call: Result<(), &str>) -> Html {
    let mut html = Html::new();
    html.raw("<h2><span class=\"method\">")
        .text(&route.method)
        .raw("</span> ")
        .text(&route.path)
        .raw("</h2>");
    html.raw("<p class=\"hint\">").text(&route.handler);
    if let Some(permission) = &route.permission {
        html.raw(", permission ").text(permission);
    } else if route.public {
        html.raw(", public");
    }
    html.raw("</p><p class=\"row\">");
    for (action, label) in [("goto", "Go to code"), ("curl", "Copy as curl")] {
        html.raw("<button type=\"button\" class=\"quiet\"")
            .attr("data-act", action);
        html.attr("data-route", &route_id(route))
            .raw(">")
            .raw(label)
            .raw("</button>");
    }
    html.raw("</p>");
    if let Err(why) = can_call {
        html.raw("<p class=\"notice\">").text(why).raw("</p>");
        return html;
    }
    html.raw("<form")
        .attr("data-route", &route_id(route))
        .raw(" novalidate>");
    html.raw("<p class=\"hint\">To ")
        .text(url)
        .raw("</p><div class=\"field\"><label for=\"identity\">Call as</label>");
    html.raw("<select id=\"identity\" data-identity>");
    option(&mut html, "", "no token");
    for name in identities {
        option(&mut html, name, name);
    }
    html.raw("</select></div>");
    let mut number = 0u32;
    let mut field = |html: &mut Html, name: String, schema: &Schema, required: bool| {
        number += 1;
        control(html, &format!("f{number}"), &name, schema, required);
    };
    for param in &route.input {
        let place = match param.place {
            In::Path => "path",
            In::Query => "query",
            In::Body => "body",
            In::Header | In::Cookie | In::Unknown => {
                html.raw("<p class=\"notice\">The header or cookie ")
                    .text(&param.name);
                html.raw(" cannot be sent from this page.</p>");
                continue;
            }
        };
        match (param.place, body_fields(&param.schema)) {
            (In::Body, Some(fields)) => {
                for one in fields {
                    field(
                        &mut html,
                        format!("body.{}", one.name),
                        &one.schema,
                        one.required,
                    );
                }
            }
            (In::Body, None) => field(&mut html, "body".into(), &param.schema, param.required),
            _ => field(
                &mut html,
                format!("{place}.{}", param.name),
                &param.schema,
                param.required,
            ),
        }
    }
    html.raw("<button type=\"submit\">Send (Ctrl+Enter)</button></form>");
    html
}

#[cfg(test)]
mod tests {
    use super::form;
    use crate::features::sample;

    #[test]
    fn the_form_has_a_label_for_each_field() {
        let explain = sample::explain();
        let text = form(
            &explain.routes[0],
            &["ana".into()],
            "https://localhost:8443",
            Ok(()),
        )
        .finish();
        assert!(text.contains("name=\"body.item\""));
        assert!(text.contains("whole number 1 to 99"));
        assert_eq!(text.matches("<label").count(), 3);
        let old = form(&explain.routes[0], &[], "", Err("too old for call")).finish();
        assert!(old.contains("too old for call") && !old.contains("<form"));
    }
}
