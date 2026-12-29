//! The Azure Blob requests. Each one is signed with Shared Key, or sent with the SAS
//! token of the credential. The client is the shared one (`v2-client`).

use v2_client::Request;
use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::http::{Answer, Http, Step};
use v2_storage::{Bytes, Range, Reader, limits, time, uri};

use crate::sign::{self, Creds, Req, VERSION};

/// How one account is authorized: Shared Key with the decoded key, or a SAS query.
pub enum Auth {
    Key(Creds),
    Sas(String),
}

pub struct Remote {
    http: Http,
    /// `https://ACCOUNT.blob.core.windows.net`, with no trailing `/`.
    pub endpoint: String,
    pub container: String,
    pub auth: Auth,
}

impl Remote {
    /// Makes the clients. Opens no connection.
    pub fn new(endpoint: String, container: String, auth: Auth) -> Result<Self, Error> {
        Ok(Self { http: Http::new()?, endpoint, container, auth })
    }

    /// The encoded path of a blob: `/container/blob`.
    pub fn blob_path(&self, blob: &str) -> String {
        format!("/{}/{}", self.container, uri::encode(blob, true))
    }

    /// The encoded path of the container: `/container`.
    pub fn container_path(&self) -> String {
        format!("/{}", self.container)
    }

    /// The URL of a path with query pairs (sorted and encoded). A SAS token is added as it is.
    fn url(&self, path: &str, query: &[(String, String)], sas: Option<&str>) -> String {
        let mut pairs: Vec<String> = query.iter().map(|(n, v)| format!("{}={}", uri::encode(n, false), uri::encode(v, false))).collect();
        pairs.sort();
        if let Some(token) = sas {
            pairs.push(token.to_owned());
        }
        if pairs.is_empty() {
            format!("{}{path}", self.endpoint)
        } else {
            format!("{}{path}?{}", self.endpoint, pairs.join("&"))
        }
    }

    /// One authorized request. `extra` holds more `x-ms-*` headers (names in lowercase).
    fn request(&self, verb: &str, path: &str, query: &[(String, String)], extra: &[(String, String)], body: Bytes) -> Result<Request, Error> {
        let method = http::Method::from_bytes(verb.as_bytes()).map_err(|_| failed("a method is not valid"))?;
        let (stamp, _) = time::stamps(limits::now_secs());
        let mut headers: Vec<(String, String)> = vec![("x-ms-date".to_owned(), sign::rfc1123(&stamp)), ("x-ms-version".to_owned(), VERSION.to_owned())];
        headers.extend(extra.iter().cloned());
        let url = match &self.auth {
            Auth::Key(creds) => {
                let req = Req { verb, length: body.len(), ms: &headers, path, query };
                let auth = sign::shared_key(creds, &req);
                headers.push(("authorization".to_owned(), auth));
                self.url(path, query, None)
            }
            Auth::Sas(token) => self.url(path, query, Some(token.as_str())),
        };
        let mut request = Request::new(method, url);
        for (name, value) in &headers {
            request = request.header(name, value).map_err(|_| failed("a header is refused by the client"))?;
        }
        Ok(request.body(body))
    }

    /// Sends one request and reads its whole answer.
    pub async fn call(
        &self,
        step: Step,
        verb: &str,
        path: &str,
        query: &[(String, String)],
        extra: &[(String, String)],
        body: Bytes,
    ) -> Result<Answer, Error> {
        let sent = body.len();
        let request = self.request(verb, path, query, extra, body)?;
        self.http.send(step, request, sent).await
    }

    /// The bytes of a blob, from one GET.
    pub async fn download(&self, path: &str, extra: &[(String, String)], range: Range) -> Result<Box<dyn Reader>, Error> {
        let request = self.request("GET", path, &[], extra, Bytes::new())?;
        self.http.download(request, range).await
    }
}
