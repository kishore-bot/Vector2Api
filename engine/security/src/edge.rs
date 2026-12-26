//! Headers that the engine adds where an answer is finished.

use http::{HeaderMap, HeaderName, HeaderValue};

/// Name and value pairs, made once at startup.
pub type Extra = [(HeaderName, HeaderValue)];

/// Adds each header that the answer does not have yet, so a handler's own stays.
pub fn add_missing(headers: &mut HeaderMap, extra: &Extra) {
    for (name, value) in extra {
        if !headers.contains_key(name) {
            headers.insert(name.clone(), value.clone());
        }
    }
}

/// `add_missing` for the header list of a `Response`.
pub fn push_missing(headers: &mut Vec<(HeaderName, HeaderValue)>, extra: &Extra) {
    // One growth at most, not one for each name.
    headers.reserve(extra.len());
    for (name, value) in extra {
        if !headers.iter().any(|(found, _)| found == name) {
            headers.push((name.clone(), value.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_answer_set_itself_wins() {
        let extra = [
            (HeaderName::from_static("x-frame-options"), HeaderValue::from_static("DENY")),
            (HeaderName::from_static("x-content-type-options"), HeaderValue::from_static("nosniff")),
        ];
        let own = HeaderValue::from_static("SAMEORIGIN");
        let mut list = vec![(extra[0].0.clone(), own.clone())];
        push_missing(&mut list, &extra);
        assert_eq!(list, [(extra[0].0.clone(), own.clone()), extra[1].clone()]);
        let mut map = HeaderMap::new();
        map.insert(extra[0].0.clone(), own.clone());
        add_missing(&mut map, &extra);
        assert_eq!(map[&extra[0].0], own);
        assert_eq!(map[&extra[1].0], "nosniff");
    }
}
