//! `AzureBackend`: the blobs of one container. The endpoint is the account address; the
//! credential is the account key (base64) or a SAS token with `sig=`. Signed links are
//! blob SAS links made with the account key; with a SAS credential there are none.

use std::sync::Arc;

use v2_sdk::Error;
use v2_storage::cloud::{self, Listing};
use v2_storage::error::{failed, no_file, settings as settings_error};
use v2_storage::http::{Step, accepted};
use v2_storage::{Backend, Budget, Bytes, Fut, Jobs, Key, Kind, Range, Reader, Settings, Stat, Upload, limits, range, time};

use crate::remote::{Auth, Remote};
use crate::sign::{self, Creds};
use crate::upload::{AzureUpload, nonce};
use crate::xml;

pub struct AzureBackend {
    remote: Arc<Remote>,
    prefix: String,
    budget: Budget,
}

/// The account name: the first label of the endpoint host. The endpoint has no path.
fn account_of(endpoint: &str) -> Result<String, Error> {
    let endpoint = endpoint.trim_end_matches('/');
    let rest = endpoint.strip_prefix("https://").or_else(|| endpoint.strip_prefix("http://")).unwrap_or(endpoint);
    if rest.contains('/') {
        return Err(settings_error("the Azure endpoint must be the account address, with no path"));
    }
    let label = rest.split('.').next().unwrap_or_default();
    if label.is_empty() || !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) {
        return Err(settings_error("the Azure endpoint must start with the account name"));
    }
    Ok(label.to_owned())
}

/// The authorization of the credential: a SAS (it has `sig=`) or the base64 account key.
fn auth_of(credential: &str, account: String) -> Result<Auth, Error> {
    if credential.contains("sig=") {
        return Ok(Auth::Sas(credential.trim_start_matches('?').to_owned()));
    }
    let key = sign::key_of(credential).ok_or_else(|| settings_error("storage credential must be the account key (base64) or a SAS token with sig="))?;
    Ok(Auth::Key(Creds { account, key }))
}

impl AzureBackend {
    /// The size of a blob, from its properties. `None` when it is missing.
    async fn size_of(&self, blob: &str) -> Result<Option<u64>, Error> {
        Ok(self.stat_of(blob).await?.map(|stat| stat.size))
    }

    async fn stat_of(&self, blob: &str) -> Result<Option<Stat>, Error> {
        let path = self.remote.blob_path(blob);
        let answer = self.remote.call(Step::Read, "HEAD", &path, &[], &[], Bytes::new()).await?;
        if answer.status == 404 {
            return Ok(None);
        }
        accepted(answer.status)?;
        let size = answer.header("content-length").and_then(|value| value.parse::<u64>().ok());
        let etag = answer.header("etag").map(str::to_owned);
        size.map(|size| Some(Stat { size, etag })).ok_or_else(|| failed("the provider gave no size"))
    }
}

impl Backend for AzureBackend {
    const NAME: &'static str = "azure";
    const KIND: Kind = Kind::Azure;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(settings: &Settings) -> Result<(), Error> {
        let Some(endpoint) = &settings.endpoint else {
            return Err(settings_error("storage endpoint needs the Azure account address, such as https://ACCOUNT.blob.core.windows.net"));
        };
        let account = account_of(endpoint)?;
        let Some(credential) = &settings.credential else {
            return Err(settings_error("[storage] kind = \"azure\" needs credential: the account key or a SAS token with sig="));
        };
        auth_of(credential, account).map(|_| ())
    }

    fn open(settings: &Settings, _jobs: Jobs, budget: Budget) -> Result<Self, Error> {
        Self::check(settings)?;
        let endpoint = settings.endpoint.clone().unwrap_or_default().trim_end_matches('/').to_owned();
        let account = account_of(&endpoint)?;
        let auth = auth_of(settings.credential.as_deref().unwrap_or_default(), account)?;
        let container = settings.bucket.clone().unwrap_or_default();
        let remote = Remote::new(endpoint, container, auth)?;
        Ok(Self { remote: Arc::new(remote), prefix: settings.prefix.clone(), budget })
    }

    fn begin(&self, key: Key) -> Fut<'_, Box<dyn Upload>> {
        let remote = Arc::clone(&self.remote);
        let blob = cloud::object_name(&self.prefix, &key);
        let buffer = self.budget.buffer();
        Box::pin(async move {
            let upload = AzureUpload { remote, blob, buffer, nonce: nonce()?, ids: Vec::new() };
            Ok(Box::new(upload) as Box<dyn Upload>)
        })
    }

    fn read(&self, key: Key, range: Range) -> Fut<'_, Box<dyn Reader>> {
        let blob = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            // `x-ms-range` is signed with the other `x-ms` headers; a plain `Range` would need its own field.
            let extra: Vec<(String, String)> = range.map(|span| ("x-ms-range".to_owned(), range::header(span))).into_iter().collect();
            self.remote.download(&self.remote.blob_path(&blob), &extra, range).await
        })
    }

    fn size(&self, key: Key) -> Fut<'_, Option<u64>> {
        let blob = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { self.size_of(&blob).await })
    }

    fn stat(&self, key: Key) -> Fut<'_, Option<Stat>> {
        let blob = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { self.stat_of(&blob).await })
    }

    fn delete(&self, key: Key) -> Fut<'_, ()> {
        let blob = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let path = self.remote.blob_path(&blob);
            let answer = self.remote.call(Step::Change, "DELETE", &path, &[], &[], Bytes::new()).await?;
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
            let mut marker: Option<String> = None;
            loop {
                let mut query = vec![
                    ("restype".to_owned(), "container".to_owned()),
                    ("comp".to_owned(), "list".to_owned()),
                    ("maxresults".to_owned(), cloud::PAGE.to_owned()),
                    ("prefix".to_owned(), base.clone()),
                ];
                if let Some(next) = &marker {
                    query.push(("marker".to_owned(), next.clone()));
                }
                let path = self.remote.container_path();
                let answer = self.remote.call(Step::List, "GET", &path, &query, &[], Bytes::new()).await?;
                accepted(answer.status)?;
                let text = answer.text()?;
                let found: Vec<(String, u64)> = xml::all_raw(text, "Blob")
                    .filter_map(|item| Some((xml::first(item, "Name")?, xml::first(item, "Content-Length")?.parse().ok()?)))
                    .collect();
                listing.page(found.iter().map(|(name, size)| (name.as_str(), *size)))?;
                marker = xml::first(text, "NextMarker").filter(|m| !m.is_empty());
                if marker.is_none() {
                    return Ok(listing.done());
                }
            }
        })
    }

    fn native_link(&self, key: Key, ttl: u64) -> Fut<'_, Option<String>> {
        let blob = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let Auth::Key(creds) = &self.remote.auth else {
                return Ok(None);
            };
            let (stamp, _) = time::stamps(limits::now_secs().saturating_add(ttl));
            let sas = sign::blob_sas(creds, &self.remote.container, &blob, &sign::iso(&stamp));
            Ok(Some(format!("{}{}?{sas}", self.remote.endpoint, self.remote.blob_path(&blob))))
        })
    }
}
