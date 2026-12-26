//! One S3 endpoint: it builds the address, signs each request with SigV4, and
//! sends it with the shared client. Path style: `https://ENDPOINT/BUCKET/OBJECT`.

use v2_client::Request;
use v2_sdk::Error;
use v2_storage::error::failed;
use v2_storage::http::{Answer, Http, Step};
use v2_storage::{Bytes, Range, Reader, time, uri};

use crate::sign::{self, Creds, Scope, sha256_hex};

pub struct Remote {
    http: Http,
    /// `https://host[:port]`, with no trailing `/`.
    endpoint: String,
    bucket: String,
    region: String,
    access: String,
    secret: String,
}

impl Remote {
    /// Makes the clients. Opens no connection.
    pub fn new(endpoint: String, bucket: String, region: String, access: String, secret: String) -> Result<Self, Error> {
        Ok(Self { http: Http::new()?, endpoint, bucket, region, access, secret })
    }

    /// The host as the request sends it: the default port is left out, as the client does.
    fn host(&self) -> String {
        let default = if self.endpoint.starts_with("https://") { ":443" } else { ":80" };
        let rest = self.endpoint.strip_prefix("https://").or_else(|| self.endpoint.strip_prefix("http://")).unwrap_or(&self.endpoint);
        rest.strip_suffix(default).unwrap_or(rest).to_owned()
    }

    /// The encoded path of an object (or of the bucket when `object` is empty).
    pub fn path(&self, object: &str) -> String {
        if object.is_empty() {
            format!("/{}", self.bucket)
        } else {
            format!("/{}/{}", self.bucket, uri::encode(object, true))
        }
    }

    fn scope<'a>(&'a self, date: &'a str) -> Scope<'a> {
        Scope { date, region: &self.region, service: "s3" }
    }

    fn creds(&self) -> Creds<'_> {
        Creds { access: &self.access, secret: &self.secret }
    }

    /// The URL of a path with query pairs, sorted and encoded the way the signature needs.
    fn url(&self, path: &str, query: &[(String, String)]) -> String {
        let mut pairs: Vec<(String, String)> = query.iter().map(|(n, v)| (uri::encode(n, false), uri::encode(v, false))).collect();
        pairs.sort();
        let joined = pairs.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("&");
        if joined.is_empty() {
            format!("{}{path}", self.endpoint)
        } else {
            format!("{}{path}?{joined}", self.endpoint)
        }
    }

    /// One signed request. `headers` are added to the signed ones; `body` is the payload.
    fn request(&self, method: &str, path: &str, query: &[(String, String)], headers: &[(String, String)], body: Bytes) -> Result<Request, Error> {
        let (stamp, date) = time::stamps(v2_storage::limits::now_secs());
        let payload = sha256_hex(&body);
        let mut signed: Vec<(String, String)> = vec![
            ("host".to_owned(), self.host()),
            ("x-amz-content-sha256".to_owned(), payload.clone()),
            ("x-amz-date".to_owned(), stamp.clone()),
        ];
        signed.extend(headers.iter().map(|(n, v)| (n.to_ascii_lowercase(), v.clone())));
        let req = sign::Req { method, path, query, headers: &signed, payload: &payload };
        let auth = sign::authorization(&self.creds(), &self.scope(&date), &stamp, &req);
        let method = http::Method::from_bytes(method.as_bytes()).map_err(|_| failed("a method is not valid"))?;
        let mut request = Request::new(method, self.url(path, query));
        for (name, value) in headers {
            request = request.header(name, value).map_err(|_| failed("a header is refused by the client"))?;
        }
        request = request
            .header("x-amz-date", &stamp)
            .and_then(|r| r.header("x-amz-content-sha256", &payload))
            .and_then(|r| r.header("authorization", &auth))
            .map_err(|_| failed("a header is refused by the client"))?;
        Ok(request.body(body))
    }

    /// Sends one request and reads its whole answer.
    pub async fn call(&self, step: Step, method: &str, path: &str, query: &[(String, String)], body: Bytes) -> Result<Answer, Error> {
        let sent = body.len();
        let request = self.request(method, path, query, &[], body)?;
        self.http.send(step, request, sent).await
    }

    /// The bytes of the object at `path`, from one GET.
    pub async fn download(&self, path: &str, headers: &[(String, String)], range: Range) -> Result<Box<dyn Reader>, Error> {
        let request = self.request("GET", path, &[], headers, Bytes::new())?;
        self.http.download(request, range).await
    }

    /// A presigned GET link for `object`, valid for `ttl` seconds.
    pub fn presign_get(&self, object: &str, ttl: u64) -> String {
        let (stamp, date) = time::stamps(v2_storage::limits::now_secs());
        let path = self.path(object);
        let headers = vec![("host".to_owned(), self.host())];
        let req = sign::Req { method: "GET", path: &path, query: &[], headers: &headers, payload: "UNSIGNED-PAYLOAD" };
        let query = sign::presigned_query(&self.creds(), &self.scope(&date), &stamp, &req, ttl);
        format!("{}{path}?{query}", self.endpoint)
    }
}
