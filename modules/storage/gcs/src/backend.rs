//! `GcsBackend`: the objects of one bucket, through the JSON API, with a service
//! account token. Signed links are V4 RSA links made here.

use std::sync::Arc;

use http::Method;
use v2_sdk::Error;
use v2_storage::cloud::{self, Listing};
use v2_storage::error::{failed, no_file, settings as settings_error};
use v2_storage::http::{Step, accepted};
use v2_storage::{Backend, Budget, Bytes, Fut, Jobs, Key, Kind, Range, Reader, Settings, Stat, Upload, range, uri};

use crate::remote::{Account, Remote, origin};
use crate::sign;
use crate::upload::GcsUpload;

pub struct GcsBackend {
    remote: Arc<Remote>,
    prefix: String,
    budget: Budget,
}

const DEFAULT_ENDPOINT: &str = "https://storage.googleapis.com";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// Reads the service account JSON of `[storage] credential`.
fn account_of(text: &str) -> Result<Account, Error> {
    let parsed: serde_json::Value = serde_json::from_str(text).map_err(|_| settings_error("storage credential must be the text of a service account JSON key"))?;
    let email = parsed.get("client_email").and_then(|v| v.as_str()).ok_or_else(|| settings_error("the service account key has no client_email"))?;
    let pem = parsed.get("private_key").and_then(|v| v.as_str()).ok_or_else(|| settings_error("the service account key has no private_key"))?;
    let token_uri = parsed.get("token_uri").and_then(|v| v.as_str()).unwrap_or(DEFAULT_TOKEN_URI);
    // A signed assertion is sent there, so it must not go in the clear.
    if !matches!(origin(token_uri), Some((true, _, _))) {
        return Err(settings_error("the token_uri of the service account key must be an https address"));
    }
    Ok(Account { email: email.to_owned(), der: sign::der_of(pem)?, token_uri: token_uri.to_owned() })
}

impl Backend for GcsBackend {
    const NAME: &'static str = "gcs";
    const KIND: Kind = Kind::Gcs;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(settings: &Settings) -> Result<(), Error> {
        let Some(text) = &settings.credential else {
            return Err(settings_error("[storage] kind = \"gcs\" needs credential: the text of a service account JSON key. The platform's own identity is not supported yet"));
        };
        account_of(text).map(|_| ())
    }

    fn open(settings: &Settings, _jobs: Jobs, budget: Budget) -> Result<Self, Error> {
        Self::check(settings)?;
        let text = settings.credential.as_deref().unwrap_or_default();
        let account = account_of(text)?;
        let endpoint = settings.endpoint.clone().unwrap_or_else(|| DEFAULT_ENDPOINT.to_owned());
        let bucket = settings.bucket.clone().unwrap_or_default();
        let remote = Remote::new(endpoint.trim_end_matches('/').to_owned(), bucket, account)?;
        Ok(Self { remote: Arc::new(remote), prefix: settings.prefix.clone(), budget })
    }

    fn begin(&self, key: Key) -> Fut<'_, Box<dyn Upload>> {
        let upload = GcsUpload {
            remote: Arc::clone(&self.remote),
            object: cloud::object_name(&self.prefix, &key),
            buffer: self.budget.buffer(),
            session: None,
            sent: 0,
        };
        Box::pin(async move { Ok(Box::new(upload) as Box<dyn Upload>) })
    }

    fn read(&self, key: Key, range: Range) -> Fut<'_, Box<dyn Reader>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let url = format!("{}?alt=media", self.remote.object_url(&object));
            let headers: Vec<(String, String)> = range.map(|span| ("range".to_owned(), range::header(span))).into_iter().collect();
            self.remote.download(url, &headers, range).await
        })
    }

    fn size(&self, key: Key) -> Fut<'_, Option<u64>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { self.size_of(&object).await })
    }

    fn stat(&self, key: Key) -> Fut<'_, Option<Stat>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { self.stat_of(&object).await })
    }

    fn delete(&self, key: Key) -> Fut<'_, ()> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let url = self.remote.object_url(&object);
            let answer = self.remote.call(Step::Change, Method::DELETE, url, &[], Bytes::new()).await?;
            if answer.status == 404 {
                return Err(no_file());
            }
            accepted(answer.status)
        })
    }

    fn list(&self, folder: Key, limit: usize) -> Fut<'_, Vec<(Key, u64)>> {
        let base = format!("{}/", cloud::object_name(&self.prefix, &folder));
        Box::pin(async move {
            let mut listing = Listing::new(&base, &folder, limit);
            let mut token: Option<String> = None;
            loop {
                // Only the names and sizes are asked for: full objects make a page too large.
                let mut url = format!(
                    "{}/storage/v1/b/{}/o?maxResults={}&fields={}&prefix={}",
                    self.remote.endpoint,
                    self.remote.bucket,
                    cloud::PAGE,
                    uri::encode("items(name,size),nextPageToken", false),
                    uri::encode(&base, false)
                );
                if let Some(next) = &token {
                    url.push_str(&format!("&pageToken={}", uri::encode(next, false)));
                }
                let answer = self.remote.call(Step::List, Method::GET, url, &[], Bytes::new()).await?;
                accepted(answer.status)?;
                let parsed: serde_json::Value = serde_json::from_str(answer.text()?).map_err(|_| failed("the listing is not JSON"))?;
                let items = parsed.get("items").and_then(|v| v.as_array());
                listing.page(items.into_iter().flatten().filter_map(|item| {
                    // The provider writes a size as a text.
                    let size = item.get("size").and_then(|v| v.as_str()).and_then(|v| v.parse().ok())?;
                    Some((item.get("name")?.as_str()?, size))
                }))?;
                token = parsed.get("nextPageToken").and_then(|v| v.as_str()).map(str::to_owned);
                if token.is_none() {
                    return Ok(listing.done());
                }
            }
        })
    }

    fn native_link(&self, key: Key, ttl: u64) -> Fut<'_, Option<String>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { Ok(Some(self.presign(&object, ttl)?)) })
    }
}

impl GcsBackend {
    /// The size of an object, from its metadata. `None` when it is missing.
    async fn size_of(&self, object: &str) -> Result<Option<u64>, Error> {
        Ok(self.stat_of(object).await?.map(|stat| stat.size))
    }

    async fn stat_of(&self, object: &str) -> Result<Option<Stat>, Error> {
        let url = format!("{}?fields=size,etag", self.remote.object_url(object));
        let answer = self.remote.call(Step::Read, Method::GET, url, &[], Bytes::new()).await?;
        if answer.status == 404 {
            return Ok(None);
        }
        accepted(answer.status)?;
        let parsed: serde_json::Value = serde_json::from_str(answer.text()?).map_err(|_| failed("the metadata is not JSON"))?;
        let size = parsed.get("size").and_then(|v| v.as_str()).and_then(|v| v.parse::<u64>().ok());
        // The JSON field has no quotes; HTTP writes an etag with them.
        let etag = parsed.get("etag").and_then(|v| v.as_str()).map(|etag| format!("\"{etag}\""));
        size.map(|size| Some(Stat { size, etag })).ok_or_else(|| failed("the provider gave no size"))
    }

    /// A V4 signed GET link, valid for `ttl` seconds, signed with the service account key.
    fn presign(&self, object: &str, ttl: u64) -> Result<String, Error> {
        let (stamp, date) = v2_storage::time::stamps(v2_storage::limits::now_secs());
        // The host as the request sends it: the default port is left out, as the client does.
        let rest = self.remote.endpoint.trim_start_matches("https://").trim_start_matches("http://");
        let default = if self.remote.endpoint.starts_with("https://") { ":443" } else { ":80" };
        let host = rest.strip_suffix(default).unwrap_or(rest).to_owned();
        let path = format!("/{}/{}", self.remote.bucket, uri::encode(object, true));
        let email = &self.remote.account.email;
        let scope = format!("{date}/auto/storage/goog4_request");
        let query = vec![
            ("X-Goog-Algorithm".to_owned(), "GOOG4-RSA-SHA256".to_owned()),
            ("X-Goog-Credential".to_owned(), format!("{email}/{scope}")),
            ("X-Goog-Date".to_owned(), stamp.clone()),
            ("X-Goog-Expires".to_owned(), ttl.to_string()),
            ("X-Goog-SignedHeaders".to_owned(), "host".to_owned()),
        ];
        let canonical = sign::canonical(&path, &query, &host);
        let to_sign = sign::string_to_sign(&stamp, &scope, &canonical);
        let signature = v2_storage::hex::encode(&sign::rs256(&self.remote.account.der, to_sign.as_bytes())?);
        let mut pairs: Vec<String> = query.iter().map(|(n, v)| format!("{}={}", uri::encode(n, false), uri::encode(v, false))).collect();
        pairs.sort();
        pairs.push(format!("X-Goog-Signature={signature}"));
        Ok(format!("{}{path}?{}", self.remote.endpoint, pairs.join("&")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // No key is read before the address is refused, so a made-up one is enough.
    #[test]
    fn a_token_address_without_https_is_refused() {
        let key = r#"{"client_email":"a@b","private_key":"x","token_uri":"http://127.0.0.1/token"}"#;
        let error = account_of(key).err().expect("refused");
        assert!(error.message().contains("token_uri"));
    }
}
