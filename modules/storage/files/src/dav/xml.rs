//! The XML of the answers. The bodies of clients are not parsed: PROPFIND always
//! gives the same properties.

pub(crate) const HEAD: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// One `response` of a multistatus. `size` is `None` for a folder.
pub(crate) fn response(href: &str, name: &str, size: Option<u64>) -> String {
    let kind = if size.is_none() { "<D:collection/>" } else { "" };
    let length = size.map_or(String::new(), |size| format!("<D:getcontentlength>{size}</D:getcontentlength>"));
    format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop><D:displayname>{}</D:displayname>\
         <D:resourcetype>{kind}</D:resourcetype>{length}</D:prop><D:status>HTTP/1.1 200 OK</D:status>\
         </D:propstat></D:response>",
        escape(href),
        escape(name)
    )
}

pub(crate) fn multistatus(responses: &str) -> String {
    format!("{HEAD}<D:multistatus xmlns:D=\"DAV:\">{responses}</D:multistatus>")
}

pub(crate) fn lock(token: &str, seconds: u64) -> String {
    format!(
        "{HEAD}<D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype>\
         <D:lockscope><D:exclusive/></D:lockscope><D:depth>0</D:depth><D:timeout>Second-{seconds}</D:timeout>\
         <D:locktoken><D:href>{}</D:href></D:locktoken></D:activelock></D:lockdiscovery></D:prop>",
        escape(token)
    )
}
