//! `S3Backend`: the objects of one bucket, through the shared client, with SigV4.
//! Every call returns a provider answer or a storage error; no key or URL is in an error.

use std::sync::Arc;

use v2_sdk::Error;
use v2_storage::cloud::{self, Listing};
use v2_storage::error::{failed, no_file};
use v2_storage::http::{Step, accepted};
use v2_storage::{Backend, Budget, Bytes, Fut, Jobs, Key, Kind, Range, Reader, Settings, Stat, Upload, range};

use crate::remote::Remote;
use crate::upload::S3Upload;
use crate::xml;

pub struct S3Backend {
    remote: Arc<Remote>,
    prefix: String,
    budget: Budget,
}

/// The region used when the entry names none: the default of the S3 SDKs.
const DEFAULT_REGION: &str = "us-east-1";

impl Backend for S3Backend {
    const NAME: &'static str = "s3";
    const KIND: Kind = Kind::S3;
    const RELEASE: &'static str = env!("CARGO_PKG_VERSION");

    fn check(settings: &Settings) -> Result<(), Error> {
        let (Some(_), Some(_)) = (&settings.access_key, &settings.secret_key) else {
            return Err(v2_storage::error::settings(
                "[storage] kind = \"s3\" needs access_key and secret_key. The platform's own identity is not supported yet",
            ));
        };
        Ok(())
    }

    fn open(settings: &Settings, _jobs: Jobs, budget: Budget) -> Result<Self, Error> {
        Self::check(settings)?;
        let endpoint = settings.endpoint.clone().unwrap_or_else(|| {
            let region = settings.region.clone().unwrap_or_else(|| DEFAULT_REGION.to_owned());
            format!("https://s3.{region}.amazonaws.com")
        });
        let region = settings.region.clone().unwrap_or_else(|| DEFAULT_REGION.to_owned());
        let bucket = settings.bucket.clone().unwrap_or_default();
        let access = settings.access_key.clone().unwrap_or_default();
        let secret = settings.secret_key.clone().unwrap_or_default();
        let remote = Remote::new(endpoint.trim_end_matches('/').to_owned(), bucket, region, access, secret)?;
        Ok(Self { remote: Arc::new(remote), prefix: settings.prefix.clone(), budget })
    }

    fn begin(&self, key: Key) -> Fut<'_, Box<dyn Upload>> {
        let upload = S3Upload {
            remote: Arc::clone(&self.remote),
            object: cloud::object_name(&self.prefix, &key),
            buffer: self.budget.buffer(),
            upload_id: None,
            parts: Vec::new(),
        };
        Box::pin(async move { Ok(Box::new(upload) as Box<dyn Upload>) })
    }

    fn read(&self, key: Key, range: Range) -> Fut<'_, Box<dyn Reader>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let path = self.remote.path(&object);
            let headers: Vec<(String, String)> = range.map(|span| ("range".to_owned(), range::header(span))).into_iter().collect();
            self.remote.download(&path, &headers, range).await
        })
    }

    fn size(&self, key: Key) -> Fut<'_, Option<u64>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let path = self.remote.path(&object);
            self.size_of(&path).await
        })
    }

    fn stat(&self, key: Key) -> Fut<'_, Option<Stat>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let path = self.remote.path(&object);
            self.stat_of(&path).await
        })
    }

    fn delete(&self, key: Key) -> Fut<'_, ()> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move {
            let path = self.remote.path(&object);
            // S3 answers success also for a file that is not there, so it is asked first.
            self.size_of(&path).await?.ok_or_else(no_file)?;
            let answer = self.remote.call(Step::Change, "DELETE", &path, &[], Bytes::new()).await?;
            accepted(answer.status)
        })
    }

    fn list(&self, folder: Key, limit: usize) -> Fut<'_, Vec<(Key, u64)>> {
        let base = format!("{}/", cloud::object_name(&self.prefix, &folder));
        Box::pin(async move {
            let path = self.remote.path("");
            let mut listing = Listing::new(&base, &folder, limit);
            let mut token: Option<String> = None;
            loop {
                let mut query = vec![
                    ("list-type".to_owned(), "2".to_owned()),
                    ("max-keys".to_owned(), cloud::PAGE.to_owned()),
                    ("prefix".to_owned(), base.clone()),
                ];
                if let Some(next) = &token {
                    query.push(("continuation-token".to_owned(), next.clone()));
                }
                let answer = self.remote.call(Step::List, "GET", &path, &query, Bytes::new()).await?;
                accepted(answer.status)?;
                let text = answer.text()?;
                let found: Vec<(String, u64)> = xml::all_raw(text, "Contents")
                    .filter_map(|item| Some((xml::first(item, "Key")?, xml::first(item, "Size")?.parse().ok()?)))
                    .collect();
                listing.page(found.iter().map(|(name, size)| (name.as_str(), *size)))?;
                let more = xml::first(text, "IsTruncated").is_some_and(|flag| flag == "true");
                token = xml::first(text, "NextContinuationToken");
                if !more || token.is_none() {
                    return Ok(listing.done());
                }
            }
        })
    }

    fn native_link(&self, key: Key, ttl: u64) -> Fut<'_, Option<String>> {
        let object = cloud::object_name(&self.prefix, &key);
        Box::pin(async move { Ok(Some(self.remote.presign_get(&object, ttl))) })
    }
}

impl S3Backend {
    /// The size of the object at `path` (a HEAD request), or `None` when it is missing.
    async fn size_of(&self, path: &str) -> Result<Option<u64>, Error> {
        Ok(self.stat_of(path).await?.map(|stat| stat.size))
    }

    async fn stat_of(&self, path: &str) -> Result<Option<Stat>, Error> {
        let answer = self.remote.call(Step::Read, "HEAD", path, &[], Bytes::new()).await?;
        if answer.status == 404 {
            return Ok(None);
        }
        accepted(answer.status)?;
        let size = answer.header("content-length").and_then(|value| value.parse::<u64>().ok());
        let etag = answer.header("etag").map(str::to_owned);
        size.map(|size| Some(Stat { size, etag })).ok_or_else(|| failed("the provider gave no size"))
    }
}

#[cfg(test)]
mod tests {
    use v2_storage::fake::{Reply, Server};
    use v2_storage::Budget;
    use v2_storage::path::tenant_folder;

    use super::*;

    fn backend(server: &Server) -> S3Backend {
        let text = |value: &str| value.to_owned();
        let remote = Remote::new(server.url.clone(), text("b"), text("us-east-1"), text("a"), text("s")).expect("remote");
        S3Backend { remote: Arc::new(remote), prefix: String::new(), budget: Budget::new(64 * 1024 * 1024) }
    }

    async fn listed(server: &Server) -> Result<Vec<(String, u64)>, String> {
        let folder = Key::within("ann", "").expect("a folder");
        let found = backend(server).list(folder, 10).await.map_err(|error| error.code().to_owned())?;
        Ok(found.into_iter().map(|(key, size)| (key.path(), size)).collect())
    }

    // A store that lies is not believed: another tenant's files, names that lead out,
    // entities of its own, a redirect and a page without an end.
    #[tokio::test]
    async fn a_listing_gives_only_names_of_the_folder_that_was_asked() {
        let (server, elsewhere) = (Server::start().await, Server::start().await);
        let (ours, theirs) = (tenant_folder("ann"), tenant_folder("eve"));
        let item = |name: String| format!("<Contents><Key>{name}</Key><Size>1</Size></Contents>");
        let names = [
            format!("{theirs}/secret"),
            format!("{ours}/../{theirs}/secret"),
            format!("{ours}/.hidden"),
            format!("{ours}/a&lt;b"),
            format!("{ours}/&outside;"),
            format!("{ours}x/near"),
            format!("{ours}/good.txt"),
        ];
        let page: String = names.map(item).concat();
        let doctype = "<!DOCTYPE a [<!ENTITY outside SYSTEM \"file:///etc/passwd\">]>";
        server.answer([Reply::new(200).body(&format!("{doctype}{page}"))]);
        assert_eq!(listed(&server).await, Ok(vec![("good.txt".to_owned(), 1)]));

        server.answer([Reply::new(302).header("Location", &elsewhere.url)]);
        assert_eq!(listed(&server).await, Err("E_STORAGE".to_owned()));
        assert!(elsewhere.seen().is_empty(), "a redirect was followed");

        server.answer([Reply::new(200).body(&"x".repeat(9 << 20))]);
        assert_eq!(listed(&server).await, Err("E_STORAGE".to_owned()));
    }
}
