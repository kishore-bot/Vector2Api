//! The discovery document (OpenID Connect Discovery 1.0, RFC 8414) and the key set.
//! The client follows no redirect, so both come from exactly the address asked.

use std::time::Instant;

use v2_client::{Client, Request};

use crate::error::Setup;
use crate::fetch::url::checked_url;
use crate::json;
use crate::keys::{KeySet, KeyStore};

const MAX_DOCUMENT: usize = 256 * 1024;

/// Where the keys of one provider come from.
#[derive(Clone, Debug)]
pub struct Source {
    pub issuer: String,
    /// The key set address from the settings. Without it, discovery names it.
    pub jwks_uri: Option<String>,
    /// The login needs the other addresses, so discovery is read in any case.
    pub discover: bool,
    /// The flavor is `dev`: plain HTTP to loopback is accepted.
    pub dev: bool,
}

/// What the discovery document says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: Option<String>,
    pub jwks_uri: String,
    /// The provider sends `iss` in the answer to the login (RFC 9207).
    pub iss_in_answer: bool,
}

impl Metadata {
    /// Reads the document. Its `issuer` must be the same text as the configured one.
    ///
    /// # Errors
    /// It is not for this issuer, or an address in it is not accepted.
    pub fn parse(bytes: &[u8], issuer: &str, dev: bool) -> Result<Self, Setup> {
        let document = json::object(bytes).ok_or(Setup("the discovery document is not a JSON object"))?;
        let text = |name: &str| document.get(name).and_then(|value| value.as_str());
        if text("issuer") != Some(issuer) {
            return Err(Setup("the discovery document names another issuer. Set issuer to the exact text of the provider"));
        }
        let endpoint = |name: &str| match text(name) {
            None => Ok(None),
            Some(url) => checked_url(url, dev).map(|()| Some(url.to_owned())),
        };
        Ok(Self {
            authorization_endpoint: endpoint("authorization_endpoint")?,
            token_endpoint: endpoint("token_endpoint")?,
            jwks_uri: endpoint("jwks_uri")?.ok_or(Setup("the discovery document has no jwks_uri"))?,
            iss_in_answer: document
                .get("authorization_response_iss_parameter_supported")
                .and_then(|value| value.as_bool())
                == Some(true),
        })
    }
}

/// Where the metadata of an OAuth server without OpenID Connect is (RFC 8414
/// section 3.1): the well-known part goes between the host and the path.
fn oauth_metadata_url(issuer: &str) -> String {
    let issuer = issuer.trim_end_matches('/');
    let host = issuer.find("://").map_or(0, |at| at + 3);
    let path = issuer[host..].find('/').map_or(issuer.len(), |at| host + at);
    format!("{}/.well-known/oauth-authorization-server{}", &issuer[..path], &issuer[path..])
}

/// `Ok(None)`: the server says that there is no such document (404).
async fn get(client: &Client, url: &str) -> Result<Option<Vec<u8>>, Setup> {
    let request = Request::get(url)
        .header("accept", "application/json")
        .map_err(|_| Setup("the request to the provider could not be made"))?;
    let mut response = client
        .send(request)
        .await
        .map_err(|_| Setup("the provider cannot be reached. Check the issuer, the network and the ca setting"))?;
    if response.status() == 404 {
        return Ok(None);
    }
    if response.status() != 200 {
        return Err(Setup("the provider did not answer 200. Check the issuer and jwks_uri; redirects are not followed"));
    }
    response
        .body()
        .read_all(MAX_DOCUMENT)
        .await
        .map(Some)
        .map_err(|_| Setup("the provider's answer is too large or broke off"))
}

const NOT_FOUND: Setup = Setup("the provider did not answer 200. Check the issuer and jwks_uri; redirects are not followed");

impl Source {
    /// One load. The store changes only when everything was right.
    pub(crate) async fn load(&self, client: &Client, store: &KeyStore) -> Result<(), Setup> {
        checked_url(&self.issuer, self.dev)?;
        let metadata = if self.discover || self.jwks_uri.is_none() {
            let url = format!("{}/.well-known/openid-configuration", self.issuer.trim_end_matches('/'));
            // Only a clear "not there" asks the other address; any other fault is one.
            let document = match get(client, &url).await? {
                Some(found) => found,
                None => get(client, &oauth_metadata_url(&self.issuer)).await?.ok_or(NOT_FOUND)?,
            };
            Some(Metadata::parse(&document, &self.issuer, self.dev)?)
        } else {
            None
        };
        let jwks = self.jwks_uri.as_deref().or(metadata.as_ref().map(|found| found.jwks_uri.as_str()));
        let jwks = jwks.ok_or(Setup("there is no jwks_uri"))?;
        checked_url(jwks, self.dev)?;
        let keys = KeySet::parse(&get(client, jwks).await?.ok_or(NOT_FOUND)?)?;
        store.install(keys, metadata, Instant::now());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::oauth_metadata_url;

    #[test]
    fn the_well_known_part_goes_before_the_path_of_the_issuer() {
        for (issuer, url) in [
            ("https://a.example", "https://a.example/.well-known/oauth-authorization-server"),
            ("https://a.example/", "https://a.example/.well-known/oauth-authorization-server"),
            ("http://127.0.0.1:81/t/1", "http://127.0.0.1:81/.well-known/oauth-authorization-server/t/1"),
        ] {
            assert_eq!(oauth_metadata_url(issuer), url);
        }
    }
}
