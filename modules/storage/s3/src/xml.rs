//! Reading the few XML answers that S3 gives (listings, upload ids, errors). The
//! texts are read by tag name; the names and keys we send are checked by the core,
//! so only the five standard entities need undoing.

/// The text of every `<tag>...</tag>` in `xml`, in order, with entities undone.
pub fn all(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        found.push(unescape(&after[..end]));
        rest = &after[end + close.len()..];
    }
    found
}

/// The inside of every `<tag>...</tag>`, as it is, for tags that hold others.
pub fn all_raw<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut rest = xml;
    std::iter::from_fn(move || {
        let after = &rest[rest.find(&open)? + open.len()..];
        let end = after.find(&close)?;
        rest = &after[end + close.len()..];
        Some(&after[..end])
    })
}

/// The first text of `<tag>`, if there is one.
pub fn first(xml: &str, tag: &str) -> Option<String> {
    all(xml, tag).into_iter().next()
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// The XML text of a value, escaped for an element.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tags_and_undoes_entities() {
        let xml = "<Contents><Key>a&amp;b.txt</Key></Contents><Contents><Key>c</Key></Contents>";
        assert_eq!(all(xml, "Key"), vec!["a&b.txt", "c"]);
        assert_eq!(first(xml, "Missing"), None);
        assert_eq!(escape("a<b"), "a&lt;b");
    }
}
