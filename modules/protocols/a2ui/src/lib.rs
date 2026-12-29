//! Experimental A2UI 1.0 surface builder for five literal Basic Catalog components.

use std::collections::{BTreeMap, BTreeSet};

use http::Uri;
use serde_json::{Value, json};
use v2_sdk::{Args, Error, Module, NoSettings, Reply, Service, Val};

const MAX_NODES: usize = 100;
const MAX_LEVELS: usize = 6;
const MAX_LIST: usize = 32;
const MAX_WIRE: usize = 32 * 1024;
const CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

struct A2ui;

impl Module for A2ui {
    type Settings = NoSettings;
    type Instance = ();
    const NAME: &'static str = "a2ui";
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");
    const SERVICES: &'static [Service<()>] = &[Service::now("a2ui.surface/1", surface)];

    fn open(_: NoSettings, _: &v2_sdk::Host) -> Result<(), Error> { Ok(()) }
}

v2_sdk::export_module!(A2ui);

fn invalid(message: &str) -> Error {
    Error::refused("E_VALIDATION", message)
}

fn identifier(text: &str) -> bool {
    let mut bytes = text.bytes();
    text.len() <= 64 && bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn host_name(text: &str) -> bool {
    !text.is_empty() && text.len() <= 253
        && text.split('.').all(|label| !label.is_empty() && label.len() <= 63
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
}

fn api_list<'a>(args: Args<'a>, valid: fn(&str) -> bool) -> Result<Vec<&'a str>, Error> {
    if args.len() > MAX_LIST {
        return Err(invalid("Use at most 32 operations or image hosts."));
    }
    (0..args.len()).map(|at| {
        let value = args.text(at)?;
        if !valid(value) {
            return Err(invalid("Use an operation identifier or image host name."));
        }
        Ok(value)
    }).collect()
}

fn text(args: Args<'_>, at: usize) -> Result<&str, Error> {
    let value = args.text(at)?;
    if value.chars().count() > 2000 {
        return Err(invalid("Keep text within 2000 characters."));
    }
    Ok(value)
}

fn image(url: &str, hosts: &[&str]) -> bool {
    if url.contains(['#', '\\', '@']) {
        return false;
    }
    url.parse::<Uri>().is_ok_and(|uri| uri.scheme_str() == Some("https")
        && uri.port_u16().is_none_or(|port| port == 443)
        && uri.host().is_some_and(|host| hosts.iter().any(|listed| host.eq_ignore_ascii_case(listed))))
}

struct Node<'a> {
    wire: Value,
    children: Vec<&'a str>,
    label: Option<Value>,
}

fn node<'a>(args: Args<'a>, operations: &[&str], hosts: &[&str]) -> Result<(&'a str, Node<'a>), Error> {
    let kind = args.text(0)?;
    let id = args.text(1)?;
    if !identifier(id) || id.starts_with("__label_") {
        return Err(invalid("Give each component a valid identifier outside the __label_ prefix."));
    }
    let mut children = Vec::new();
    let mut label = None;
    let wire = match kind {
        "Text" => json!({"id":id, "component":"Text", "text":text(args, 2)?}),
        "Image" => {
            let url = text(args, 2)?;
            if !image(url, hosts) {
                return Err(invalid("Use an HTTPS image on an approved host."));
            }
            json!({"id":id, "component":"Image", "url":url, "description":text(args, 3)?})
        }
        "Button" => {
            let action = args.text(3)?;
            if !operations.contains(&action) {
                return Err(invalid("Use a configured button operation."));
            }
            let label_id = format!("__label_{id}");
            label = Some(json!({"id":label_id, "component":"Text", "text":text(args, 2)?}));
            json!({"id":id, "component":"Button", "child":label_id, "action":{"event":{"name":action}}})
        }
        "Row" | "Column" => {
            let list = args.list(2)?;
            if list.is_empty() || list.len() > MAX_NODES {
                return Err(invalid("Give a row or column 1 to 100 children."));
            }
            children = (0..list.len()).map(|at| {
                let child = list.text(at)?;
                if !identifier(child) {
                    return Err(invalid("Give each child a valid component identifier."));
                }
                Ok(child)
            }).collect::<Result<_, Error>>()?;
            json!({"id":id, "component":kind, "children":children})
        }
        _ => return Err(invalid("Use Text, Image, Button, Row, or Column.")),
    };
    Ok((id, Node { wire, children, label }))
}

fn visit<'a>(
    id: &'a str, nodes: &BTreeMap<&str, Node<'a>>, depth: usize, seen: &mut BTreeSet<&'a str>,
) -> Result<(), Error> {
    if depth > MAX_LEVELS || !seen.insert(id) {
        return Err(invalid("Use one tree with no repeated nodes and at most six levels."));
    }
    let found = nodes.get(id).ok_or_else(|| invalid("The surface refers to an unknown component."))?;
    if depth == MAX_LEVELS && found.label.is_some() {
        return Err(invalid("A button label must fit within six levels."));
    }
    for child in &found.children {
        visit(child, nodes, depth + 1, seen)?;
    }
    Ok(())
}

fn surface(_: &(), args: Args<'_>) -> Result<Reply, Error> {
    let id = args.text(0)?;
    let components = args.list(1)?;
    if !identifier(id) || components.is_empty() || components.len() > MAX_NODES {
        return Err(invalid("Give a surface identifier and 1 to 100 components."));
    }
    let operations = api_list(args.list(2)?, identifier)?;
    let hosts = api_list(args.list(3)?, host_name)?;
    let mut nodes = BTreeMap::new();
    let mut total = 0;
    for at in 0..components.len() {
        let (node_id, node) = node(components.list(at)?, &operations, &hosts)?;
        total += 1 + usize::from(node.label.is_some());
        if total > MAX_NODES || nodes.insert(node_id, node).is_some() {
            return Err(invalid("Use at most 100 unique components including button labels."));
        }
    }
    let mut seen = BTreeSet::new();
    visit("root", &nodes, 1, &mut seen)?;
    if seen.len() != nodes.len() {
        return Err(invalid("Every component must belong to the root tree."));
    }
    let components: Vec<_> = nodes.into_values().flat_map(|one| [Some(one.wire), one.label].into_iter().flatten()).collect();
    let wire = json!({"version":"1.0","createSurface":{"surfaceId":id,"catalogId":CATALOG,"components":components}}).to_string();
    if wire.len() > MAX_WIRE {
        return Err(invalid("Keep the surface within 32 KiB."));
    }
    Ok(Val::from(wire).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_approved_https_image_hosts_are_accepted() {
        let hosts = ["images.example"];
        assert!(image("https://images.example/logo.png", &hosts));
        assert!(!image("https://not-images.example/logo.png", &hosts));
        assert!(!image("https://images.example:444/logo.png", &hosts));
        assert!(!image("http://images.example/logo.png", &hosts));
    }

    #[test]
    fn tree_rejects_duplicates_missing_nodes_and_depth_overflow() {
        let cyclic = Node { wire: Value::Null, children: vec!["root"], label: None };
        let nodes = BTreeMap::from([("root", cyclic)]);
        assert!(visit("root", &nodes, 1, &mut BTreeSet::new()).is_err());
        assert!(visit("elsewhere", &nodes, 1, &mut BTreeSet::new()).is_err());
        assert!(visit("root", &nodes, MAX_LEVELS + 1, &mut BTreeSet::new()).is_err());
    }
}
