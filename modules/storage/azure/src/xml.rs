//! Reading the XML answers of Azure (blob names, the next marker). Texts are read by tag
//! name; only the five standard entities need undoing.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names_and_an_empty_marker() {
        let xml = "<Blob><Name>a&amp;b.txt</Name></Blob><Blob><Name>c</Name></Blob><NextMarker />";
        assert_eq!(all(xml, "Name"), vec!["a&b.txt", "c"]);
        assert_eq!(first(xml, "NextMarker"), None);
    }
}
