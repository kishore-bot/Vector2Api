//! The tree of the side bar: features, their routes, contracts and classes.

use serde::Serialize;
use v2_studio_format::{Explain, Place, Role};

use super::names::{route_id, short};

#[derive(Debug, Default, Serialize)]
pub struct Node {
    pub label: String,
    pub detail: String,
    /// The name of a VS Code icon.
    pub icon: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub line: u32,
    /// Set for a route: it can be called and copied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// The key of a line of "Suggestions", and which buttons it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    pub children: Vec<Node>,
}

fn node(label: String, detail: &str, icon: &'static str, at: Option<&Place>) -> Node {
    Node {
        label,
        detail: detail.to_string(),
        icon,
        file: at.map(|at| at.file.clone()),
        line: at.map_or(0, |at| at.line),
        ..Node::default()
    }
}

/// The names of the features, `app` last for what belongs to none.
pub fn features(explain: &Explain) -> Vec<Option<&str>> {
    let mut names: Vec<Option<&str>> = explain
        .features
        .iter()
        .map(|f| Some(f.name.as_str()))
        .collect();
    let loose = explain.routes.iter().any(|r| r.feature.is_none())
        || explain.units.iter().any(|u| u.feature.is_none());
    if loose {
        names.push(None);
    }
    names
}

pub fn tree(explain: &Explain) -> Vec<Node> {
    features(explain)
        .into_iter()
        .map(|name| {
            let mut feature = node(name.unwrap_or("app").to_string(), "", "package", None);
            for route in explain
                .routes
                .iter()
                .filter(|r| r.feature.as_deref() == name)
            {
                let mut child = node(
                    route_id(route),
                    short(&route.handler),
                    "globe",
                    Some(&route.at),
                );
                child.route = Some(route_id(route));
                feature.children.push(child);
            }
            for contract in explain
                .contracts
                .iter()
                .filter(|c| c.feature.as_deref() == name)
            {
                let label = short(&contract.id).to_string();
                feature.children.push(node(
                    label,
                    "contract",
                    "symbol-interface",
                    Some(&contract.at),
                ));
            }
            for unit in explain
                .units
                .iter()
                .filter(|u| u.feature.as_deref() == name)
            {
                let (detail, icon) = match unit.role {
                    Role::Service => ("service", "gear"),
                    Role::Repo => ("repo", "database"),
                    Role::Unit => ("unit", "symbol-class"),
                    _ => ("provider", "plug"),
                };
                feature.children.push(node(
                    short(&unit.id).to_string(),
                    detail,
                    icon,
                    Some(&unit.at),
                ));
            }
            feature
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::tree;
    use crate::features::sample;

    #[test]
    fn features_hold_routes_contracts_and_classes() {
        let nodes = tree(&sample::explain());
        assert_eq!(nodes[0].label, "orders");
        assert_eq!(nodes[0].children[0].route.as_deref(), Some("POST /orders"));
        assert!(nodes[1].children.iter().any(|n| n.detail == "contract"));
    }
}
