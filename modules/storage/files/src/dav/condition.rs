//! The `If` header (RFC 4918, section 10.4): the request runs only when one of its
//! lists is true. A state token is true when it is a lock on the resource. No
//! entity tag is given out here, so a condition on one is never true. A header
//! that is not understood is not true.

use super::locks::Locks;
use super::path;

/// `(Not?, state token)`; an entity tag is `None`.
type Condition<'a> = (bool, Option<&'a str>);

/// One list and the resource it is about; without one, that of the request.
struct List<'a> {
    resource: Option<&'a str>,
    conditions: Vec<Condition<'a>>,
}

fn parse(mut text: &str) -> Option<Vec<List<'_>>> {
    let mut lists = Vec::new();
    let mut resource = None;
    loop {
        text = text.trim_start();
        if text.is_empty() {
            return (!lists.is_empty()).then_some(lists);
        }
        if let Some(rest) = text.strip_prefix('<') {
            let (tag, rest) = rest.split_once('>')?;
            resource = Some(tag);
            text = rest.trim_start();
            if !text.starts_with('(') {
                return None;
            }
            continue;
        }
        text = text.strip_prefix('(')?;
        let mut conditions = Vec::new();
        loop {
            text = text.trim_start();
            if let Some(rest) = text.strip_prefix(')') {
                text = rest;
                break;
            }
            let not = text.get(..3).is_some_and(|word| word.eq_ignore_ascii_case("not"));
            if not {
                text = text[3..].trim_start();
            }
            if let Some(rest) = text.strip_prefix('<') {
                let (token, rest) = rest.split_once('>')?;
                conditions.push((not, Some(token)));
                text = rest;
            } else {
                let (_, rest) = text.strip_prefix('[')?.split_once(']')?;
                conditions.push((not, None));
                text = rest;
            }
        }
        if conditions.is_empty() {
            return None;
        }
        lists.push(List { resource, conditions });
    }
}

/// What the request is about: its own path and that of its `Destination`.
pub(super) struct About<'a> {
    /// Tenant and user.
    pub(super) who: (&'a str, &'a str),
    pub(super) key: &'a str,
    pub(super) destination: Option<&'a str>,
    pub(super) prefix: &'a str,
    pub(super) host: Option<&'a str>,
}

/// Whether the header lets the request run.
pub(super) fn holds(locks: &Locks, header: &str, about: &About<'_>, now: u64) -> bool {
    let Some(lists) = parse(header) else { return false };
    let destination = about.destination.and_then(|to| path::key_of(about.prefix, to, about.host).ok());
    lists.iter().any(|list| {
        // A list with an address is about that resource only. One without may name
        // a lock of anything the request touches: its path, below it, or the target.
        let named = list.resource.map(|tag| path::key_of(about.prefix, tag, about.host).ok());
        let locked = |token: &str| match &named {
            Some(key) => key.as_deref().is_some_and(|key| locks.has(about.who, key, false, token, now)),
            None => [Some(about.key), destination.as_deref()]
                .into_iter()
                .flatten()
                .any(|key| locks.has(about.who, key, true, token, now)),
        };
        list.conditions.iter().all(|(not, token)| token.is_some_and(locked) != *not)
    })
}
