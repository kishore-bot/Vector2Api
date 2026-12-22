//! Path matching. Fixed paths use one hash lookup. Paths with `{name}` parts
//! use a segment tree where a fixed segment wins over a parameter.

use std::collections::HashMap;

use http::{HeaderValue, Method};

use crate::query::percent_decode;

#[derive(Default)]
pub(crate) struct Methods {
    routes: Vec<(Method, usize)>,
}

impl Methods {
    fn add(&mut self, method: Method, route: usize) -> bool {
        if self.find(&method).is_some() {
            return false;
        }
        self.routes.push((method, route));
        true
    }

    pub(crate) fn find(&self, method: &Method) -> Option<usize> {
        self.routes
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, route)| *route)
    }

    /// Value for the `Allow` header of a 405 answer.
    pub(crate) fn allow(&self) -> HeaderValue {
        let names: Vec<&str> = self.routes.iter().map(|(m, _)| m.as_str()).collect();
        HeaderValue::from_str(&names.join(", ")).expect("method names are valid header text")
    }
}

#[derive(Default)]
struct Node {
    fixed: HashMap<Box<str>, Node>,
    param: Option<Box<Node>>,
    methods: Methods,
}

#[derive(Default)]
pub(crate) struct Router {
    exact: HashMap<Box<str>, Methods>,
    tree: Node,
}

impl Router {
    /// Returns false when the method and path are already taken.
    pub(crate) fn add(&mut self, method: Method, pattern: &str, route: usize) -> bool {
        if !pattern.contains('{') {
            return self
                .exact
                .entry(pattern.into())
                .or_default()
                .add(method, route);
        }
        let mut node = &mut self.tree;
        for segment in pattern.trim_start_matches('/').split('/') {
            node = if segment.starts_with('{') {
                node.param.get_or_insert_default()
            } else {
                node.fixed.entry(segment.into()).or_default()
            };
        }
        node.methods.add(method, route)
    }

    /// The methods of a path and the decoded `{name}` values in order.
    pub(crate) fn find(&self, path: &str) -> Option<(&Methods, Vec<Box<str>>)> {
        if let Some(methods) = self.exact.get(path) {
            return Some((methods, Vec::new()));
        }
        let segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
        let mut values = Vec::new();
        let methods = walk(&self.tree, &segments, &mut values)?;
        Some((methods, values))
    }
}

fn walk<'a>(node: &'a Node, rest: &[&str], values: &mut Vec<Box<str>>) -> Option<&'a Methods> {
    let Some((segment, rest)) = rest.split_first() else {
        return (!node.methods.routes.is_empty()).then_some(&node.methods);
    };
    if let Some(next) = node.fixed.get(*segment)
        && let Some(found) = walk(next, rest, values)
    {
        return Some(found);
    }
    let next = node.param.as_deref()?;
    if segment.is_empty() {
        return None;
    }
    values.push(percent_decode(segment)?.into());
    let found = walk(next, rest, values);
    if found.is_none() {
        values.pop();
    }
    found
}
