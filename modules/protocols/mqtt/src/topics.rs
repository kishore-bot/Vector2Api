//! Topic filters of MQTT 5 (section 4.7), compared level by level.

/// The longest filter in the settings or in `@on_message`.
const MOST_FILTER: usize = 200;

/// Levels of text, `+` for one level, `#` for all the rest. Topics of the broker
/// itself (`$...`) and shared filters are not taken.
pub(crate) fn valid_filter(filter: &str) -> bool {
    let levels = filter.split('/').count();
    !filter.is_empty()
        && filter.len() <= MOST_FILTER
        && !filter.starts_with('$')
        && !filter.contains('\0')
        && filter.split('/').enumerate().all(|(at, level)| match level {
            "+" => true,
            "#" => at + 1 == levels,
            _ => !level.contains(['+', '#']),
        })
}

pub(crate) fn matches(filter: &str, topic: &str) -> bool {
    if topic.starts_with('$') {
        return false;
    }
    let mut found = topic.split('/');
    for level in filter.split('/') {
        match (level, found.next()) {
            // `a/#` also takes `a`.
            ("#", _) => return true,
            ("+", Some(_)) => {}
            (level, Some(part)) if level == part => {}
            _ => return false,
        }
    }
    found.next().is_none()
}

/// Whether one topic can match both filters.
pub(crate) fn overlap(first: &str, second: &str) -> bool {
    let (mut first, mut second) = (first.split('/'), second.split('/'));
    loop {
        match (first.next(), second.next()) {
            (Some("#"), _) | (_, Some("#")) => return true,
            (Some(a), Some(b)) if a == "+" || b == "+" || a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// The tenant of a fixed map. Entries that overlap have one tenant, which the
/// settings check, so the first match is the only answer.
pub(crate) fn tenant_of<'a>(map: &'a [(String, String)], topic: &str) -> Option<&'a str> {
    map.iter().find(|(filter, _)| matches(filter, topic)).map(|(_, tenant)| tenant.as_str())
}

/// What is wrong with a map of `filter=tenant`, or `None`.
pub(crate) fn wrong_map(map: &[(String, String)]) -> Option<String> {
    for (at, (filter, tenant)) in map.iter().enumerate() {
        if !valid_filter(filter) {
            return Some(format!("tenants has {filter}: write a topic filter with + or #, not *"));
        }
        let other = map[at + 1..].iter().find(|(other, to)| to != tenant && overlap(filter, other));
        if let Some((other, _)) = other {
            return Some(format!("tenants gives {filter} and {other} two tenants, and one topic can match both"));
        }
    }
    None
}
