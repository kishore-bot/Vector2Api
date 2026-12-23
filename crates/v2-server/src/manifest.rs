//! The file that `vector build --native` writes.
//!
//! The first line names the format, its version and the SHA-256 of the rest
//! of the file, which is JSON:
//!
//! ```text
//! vector2-native 3 sha256:<64 hex digits>
//! {"app": ..., "routes": [...], ...}
//! ```
//!
//! The digest covers the exact bytes, so a changed or cut file is refused
//! before anything in it is read. Unknown fields are refused too: a newer
//! export must not be half understood by an older server.

use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::Value as Json;

pub const FORMAT: &str = "vector2-native";
/// 2: row routes (`row`) next to pages. 3: fixed answers (`fixed`), such
/// as `/openapi.json`.
pub const VERSION: u32 = 3;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// What was exported, such as `app.py`. Only for messages.
    pub app: String,
    pub flavor: String,
    pub server: Server,
    pub limits: Limits,
    pub auth: Option<Auth>,
    pub database: Option<Database>,
    pub routes: Vec<RouteSpec>,
    /// Parts of the app that this server does not run. Each needs
    /// `--allow-partial`.
    pub missing: Vec<Missing>,
    /// Said at startup, and not a reason to refuse.
    pub warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub host: String,
    pub port: u16,
    /// Relative to the project folder.
    pub cert: Option<String>,
    pub key: Option<String>,
    /// HTTP/1.1 and HTTP/2 over TLS on the port of HTTP/3. Missing in older
    /// files, which means off.
    #[serde(default)]
    pub http_tcp: bool,
}

/// `vector2.Limits`, without the Python queue. Times are in seconds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_connections: usize,
    pub max_streams_per_connection: u32,
    pub max_inflight: usize,
    pub max_memory: Option<u64>,
    pub tenant_inflight: Option<usize>,
    pub tenant_rate: Option<f64>,
    pub tenant_burst: u32,
    pub max_header_bytes: u64,
    pub max_body_bytes: usize,
    pub handshake_timeout: f64,
    pub idle_timeout: f64,
    pub request_deadline: f64,
    pub write_timeout: f64,
    pub drain: f64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Auth {
    /// Fixed tokens of the dev flavor. Only their SHA-256 is written.
    Tokens {
        tokens: Vec<TokenSpec>,
    },
    Oidc(Box<OidcSpec>),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenSpec {
    /// Hex of the SHA-256 of the token.
    pub sha256: String,
    pub tenant: String,
    pub permissions: Vec<String>,
}

/// `[auth]`. Durations are in seconds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcSpec {
    pub issuer: String,
    pub audience: String,
    pub algorithms: Vec<String>,
    pub jwks_uri: Option<String>,
    /// Relative to the project folder.
    pub ca: Option<String>,
    pub clock_skew: u64,
    pub refresh_interval: u64,
    pub max_age: u64,
    pub tenant_claim: String,
    pub user_claim: String,
    pub permissions_claim: String,
}

/// `[database]`, PostgreSQL. Times are in seconds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    pub host: String,
    pub port: u16,
    pub name: String,
    pub user: String,
    /// The name of the secret in the vault, such as `database.password`.
    /// Never the value.
    pub password: Option<String>,
    pub tls: bool,
    /// Relative to the project folder.
    pub ca: Option<String>,
    pub pool: u32,
    pub wait: f64,
    pub statement_timeout: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteSpec {
    /// `Unit.name`
    pub name: String,
    pub method: String,
    pub path: String,
    pub public: bool,
    pub allow: Option<String>,
    pub essential: bool,
    /// Number of the unit, and how many requests it takes at once.
    pub gate: Option<(usize, usize)>,
    /// A page that this server answers.
    pub page: Option<PageSpec>,
    /// One row by its key, which this server answers.
    pub row: Option<RowSpec>,
    /// The same answer each time, such as `/openapi.json`.
    pub fixed: Option<FixedSpec>,
    /// Why an operation that is neither needs Python.
    pub reason: Option<String>,
}

impl RouteSpec {
    /// Answered by this server, without Python.
    pub fn is_native(&self) -> bool {
        self.page.is_some() || self.row.is_some() || self.fixed.is_some()
    }
}

/// A route that always gives the same answer, with status 200.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedSpec {
    /// Name and value of each header, as a handler may set them.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// `vector2.data.row.RowPlan`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowSpec {
    pub kind: String,
    /// The key in the path.
    pub key: ShownSpec,
    pub statement: String,
    /// Where each `$n` comes from: `["key"]`, `["tenant"]`, `["fixed", value]`,
    /// `["field", i]`, `["sent", i]`, `["query", i]` or `["uuid"]`.
    pub params: Vec<Json>,
    pub shown: Vec<ShownSpec>,
    pub missing: String,
    pub tenant: bool,
    /// The JSON body of a create or an update.
    pub body: Option<Json>,
    /// The version of a delete, `?version=`.
    pub query: Vec<ParamSpec>,
    /// For each body field, the tagged value when the client leaves it out.
    pub defaults: Vec<Json>,
    pub version_at: Option<usize>,
    pub exists: Option<String>,
    pub exists_params: Vec<Json>,
    /// (body field, statement, message of the 404).
    pub refs: Vec<(usize, String, String)>,
    /// (constraint, status, message), see `vector2.data.db.explanations`.
    pub rules: Vec<(String, u16, String)>,
    pub taken: String,
    pub stale: String,
    pub in_use: String,
    /// Seconds of the transaction.
    pub timeout: f64,
}

/// `vector2.data.page.PagePlan` and the query parameters of its route.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageSpec {
    pub query: Vec<ParamSpec>,
    pub statements: Vec<String>,
    /// Tagged values, see `crate::shape::fixed`.
    pub values: Vec<Json>,
    pub filters: usize,
    pub size: i64,
    pub shown: Vec<ShownSpec>,
    pub cursor: Vec<(usize, Json)>,
    pub replica: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub name: String,
    pub shape: Json,
    pub optional: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownSpec {
    pub name: String,
    pub shape: Json,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Missing {
    pub part: String,
    pub reason: String,
}

impl Manifest {
    /// Checks the first line and the digest, then reads the JSON.
    ///
    /// # Errors
    /// A message for the person who starts the server.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let at = bytes
            .iter()
            .position(|&b| b == b'\n')
            .ok_or("the manifest has no header line. Run `vector build --native` again")?;
        let (head, body) = (&bytes[..at], &bytes[at + 1..]);
        let head = std::str::from_utf8(head).map_err(|_| "the header line is not text")?;
        let mut words = head.split(' ');
        let (format, version, sum) = (words.next(), words.next(), words.next());
        if format != Some(FORMAT) || words.next().is_some() {
            return Err("this is not a manifest of `vector build --native`".into());
        }
        if version != Some(&*VERSION.to_string()) {
            return Err(format!(
                "the manifest has version {}, this server reads version {VERSION}. \
                 Export it again with the Vector2API of this server",
                version.unwrap_or("?")
            ));
        }
        let wanted = sum
            .and_then(|sum| sum.strip_prefix("sha256:"))
            .ok_or("the header line has no sha256")?;
        if !wanted.eq_ignore_ascii_case(&sha256_hex(body)) {
            return Err(
                "the manifest was changed after export: its digest does not fit. \
                 Run `vector build --native` again"
                    .into(),
            );
        }
        serde_json::from_slice(body).map_err(|e| format!("the manifest is damaged: {e}"))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for byte in digest(&SHA256, bytes).as_ref() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{"app":"app.py","flavor":"dev",
        "server":{"host":"127.0.0.1","port":0,"cert":null,"key":null},
        "limits":{"max_connections":10,"max_streams_per_connection":10,"max_inflight":10,
            "max_memory":null,"tenant_inflight":null,"tenant_rate":null,"tenant_burst":20,
            "max_header_bytes":16384,"max_body_bytes":1024,"handshake_timeout":10,
            "idle_timeout":30,"request_deadline":30,"write_timeout":10,"drain":10},
        "auth":null,"database":null,"routes":[],"missing":[],"warnings":[]}"#;

    pub(crate) fn file(body: &str) -> Vec<u8> {
        format!(
            "{FORMAT} {VERSION} sha256:{}\n{body}",
            sha256_hex(body.as_bytes())
        )
        .into_bytes()
    }

    #[test]
    fn reads_a_good_manifest() {
        let manifest = Manifest::parse(&file(BODY)).unwrap();
        assert_eq!(manifest.app, "app.py");
        assert!(manifest.routes.is_empty());
    }

    #[test]
    fn http_tcp_is_off_unless_the_file_says_so() {
        assert!(!Manifest::parse(&file(BODY)).unwrap().server.http_tcp);
        let body = BODY.replacen("\"key\":null}", "\"key\":null,\"http_tcp\":true}", 1);
        assert!(Manifest::parse(&file(&body)).unwrap().server.http_tcp);
    }

    #[test]
    fn refuses_a_changed_one() {
        let mut bytes = file(BODY);
        let last = bytes.len() - 2;
        bytes[last] = b' ';
        assert!(
            Manifest::parse(&bytes)
                .unwrap_err()
                .contains("changed after export")
        );
    }

    #[test]
    fn refuses_other_versions_and_formats() {
        let body = BODY.as_bytes();
        for old in [1, VERSION + 1] {
            let other = format!("{FORMAT} {old} sha256:{}\n", sha256_hex(body));
            let error = Manifest::parse(&[other.as_bytes(), body].concat()).unwrap_err();
            assert!(error.contains(&format!("version {old}")), "{error}");
        }
        assert!(Manifest::parse(b"{}").is_err());
        assert!(Manifest::parse(b"something 1 sha256:00\n{}").is_err());
    }

    #[test]
    fn refuses_unknown_fields() {
        let body = BODY.replacen("\"warnings\":[]", "\"warnings\":[],\"extra\":1", 1);
        let error = Manifest::parse(&file(&body)).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
    }
}
