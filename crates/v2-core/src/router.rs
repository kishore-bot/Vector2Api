//! Path matching. Fixed paths use one hash lookup. Paths with `{name}` parts
//! use a segment tree where a fixed segment wins over a parameter.

use std::collections::{HashMap, HashSet};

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

/// Whether the last segment of a pattern is `{name:*}`: one or more segments below.
pub(crate) fn is_catch_all(segment: &str) -> bool {
    segment.starts_with('{') && segment.ends_with(":*}")
}

#[derive(Default)]
struct Node {
    fixed: HashMap<Box<str>, Node>,
    param: Option<Box<Node>>,
    /// Routes of a `{name:*}` below this node. Empty when there are none.
    rest: Methods,
    methods: Methods,
}

#[derive(Default)]
pub(crate) struct Router {
    exact: HashMap<Box<str>, Methods>,
    /// Fixed folders that hold a `{name:*}` route, such as `/dav` for
    /// `/dav/{path:*}`. Only these take a trailing `/` on their own path.
    folders: HashSet<Box<str>>,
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
        let mut segments: Vec<&str> = pattern.trim_start_matches('/').split('/').collect();
        let catch_all = segments.last().is_some_and(|last| is_catch_all(last));
        if catch_all {
            segments.pop();
            if !segments.is_empty() && !segments.iter().any(|segment| segment.starts_with('{')) {
                self.folders
                    .insert(format!("/{}", segments.join("/")).into());
            }
        }
        let mut node = &mut self.tree;
        for segment in segments {
            node = if segment.starts_with('{') {
                node.param.get_or_insert_default()
            } else {
                node.fixed.entry(segment.into()).or_default()
            };
        }
        if catch_all {
            return node.rest.add(method, route);
        }
        node.methods.add(method, route)
    }

    /// The methods of a path and the decoded `{name}` values in order. A
    /// `{name:*}` gets the rest of the path as one value, joined with `/`.
    pub(crate) fn find(&self, path: &str) -> Option<(&Methods, Vec<Box<str>>)> {
        if let Some(methods) = self.exact.get(path) {
            return Some((methods, Vec::new()));
        }
        // A folder with a `{name:*}` route takes one trailing `/`: `/dav/` is
        // the route `/dav`, as file clients expect. Other routes keep `/x/` as
        // a different path. Only a miss pays for these lookups.
        if let Some(trimmed) = path.strip_suffix('/').filter(|rest| !rest.is_empty())
            && self.folders.contains(trimmed)
            && let Some(methods) = self.exact.get(trimmed)
        {
            return Some((methods, Vec::new()));
        }
        let segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
        let mut values = Vec::new();
        let methods = walk(&self.tree, &segments, &mut values)?;
        Some((methods, values))
    }
}

fn walk<'a>(node: &'a Node, segments: &[&str], values: &mut Vec<Box<str>>) -> Option<&'a Methods> {
    let Some((segment, rest)) = segments.split_first() else {
        return (!node.methods.routes.is_empty()).then_some(&node.methods);
    };
    if let Some(next) = node.fixed.get(*segment)
        && let Some(found) = walk(next, rest, values)
    {
        return Some(found);
    }
    if let Some(next) = node.param.as_deref()
        && !segment.is_empty()
    {
        values.push(percent_decode(segment)?.into());
        let found = walk(next, rest, values);
        if found.is_none() {
            values.pop();
        }
        if found.is_some() {
            return found;
        }
    }
    if node.rest.routes.is_empty() {
        return None;
    }
    // A trailing `/` is allowed: `/files/docs/` is the same as `/files/docs`.
    let segments = match segments.split_last() {
        Some((last, head)) if last.is_empty() && !head.is_empty() => head,
        _ => segments,
    };
    values.push(catch_all(segments)?);
    Some(&node.rest)
}

/// The rest of a path as one decoded value. A segment that is empty, is `.` or
/// `..` after decoding, or holds a `/` or `\` is refused, so no value can walk
/// out of the folder it names.
fn catch_all(segments: &[&str]) -> Option<Box<str>> {
    let mut joined = String::new();
    for (at, segment) in segments.iter().enumerate() {
        let decoded = percent_decode(segment)?;
        if decoded.is_empty()
            || matches!(decoded.as_ref(), "." | "..")
            || decoded.contains(['/', '\\', '\0'])
        {
            return None;
        }
        if at > 0 {
            joined.push('/');
        }
        joined.push_str(&decoded);
    }
    Some(joined.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router(patterns: &[&str]) -> Router {
        let mut router = Router::default();
        for (index, pattern) in patterns.iter().enumerate() {
            assert!(router.add(Method::GET, pattern, index));
        }
        router
    }

    #[test]
    fn catch_all_takes_the_rest_as_one_decoded_value() {
        let router = router(&["/dav/{path:*}"]);
        let (_, values) = router.find("/dav/a/b%20c/d.txt").unwrap();
        assert_eq!(values, vec!["a/b c/d.txt".into()]);
        let (_, values) = router.find("/dav/docs/").unwrap();
        assert_eq!(values, vec!["docs".into()]);
        assert!(router.find("/dav").is_none());
        assert!(router.find("/dav/").is_none());
    }

    #[test]
    fn a_fixed_route_takes_one_trailing_slash() {
        let router = router(&["/dav", "/dav/{path:*}"]);
        let (methods, values) = router.find("/dav/").unwrap();
        assert_eq!(methods.find(&Method::GET), Some(0));
        assert!(values.is_empty());
        let (methods, _) = router.find("/dav/a").unwrap();
        assert_eq!(methods.find(&Method::GET), Some(1));
        assert!(router.find("/dav//").is_none());
        assert!(router.find("/").is_none());
        // A route without a `{name:*}` folder keeps `/x/` as another path.
        let plain = router(&["/orders"]);
        assert!(plain.find("/orders/").is_none());
    }

    #[test]
    fn catch_all_refuses_traversal_and_separators() {
        let router = router(&["/dav/{path:*}"]);
        for path in [
            "/dav/../x",
            "/dav/a/./b",
            "/dav/%2e%2e/x",
            "/dav/a%2Fb",
            "/dav/a\\b",
            "/dav/a//b",
            "/dav/a%00",
        ] {
            assert!(router.find(path).is_none(), "{path}");
        }
    }

    #[test]
    fn fixed_and_parameter_routes_win_over_the_catch_all() {
        let router = router(&["/dav/{path:*}", "/dav/fixed", "/dav/{name}"]);
        let (_, values) = router.find("/dav/fixed").unwrap();
        assert!(values.is_empty());
        let (_, values) = router.find("/dav/one").unwrap();
        assert_eq!(values, vec!["one".into()]);
        let (_, values) = router.find("/dav/one/two").unwrap();
        assert_eq!(values, vec!["one/two".into()]);
    }
}
