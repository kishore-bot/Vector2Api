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
//! export must not be half understood by an older server. So are missing
//! ones, also those that may be null: a route without its `allow` must not
//! lose its permission check.

use std::io::Read as _;
use std::path::Path;

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Deserializer};
use serde_json::Value as Json;

pub const FORMAT: &str = "vector2-native";
/// 2: row routes (`row`) next to pages. 3: fixed answers (`fixed`), such
/// as `/openapi.json`.
pub const VERSION: u32 = 3;
/// The most bytes of a manifest. One that `vector build --native` writes is
/// far smaller, even for an app with thousands of routes.
pub const MAX_BYTES: u64 = 64 << 20;
/// The flavors of `vector2.config.settings.FLAVORS`. The flavor names the
/// key file of the vault, so no other text may get into that path.
pub const FLAVORS: [&str; 3] = ["dev", "uat", "release"];

/// A field that may be null, but must be there: serde would read a missing
/// `Option` as `None`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(from: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// What was exported, such as `app.py`. Only for messages.
    pub app: String,
    pub flavor: String,
    pub server: Server,
    pub limits: Limits,
    #[serde(deserialize_with = "present")]
    pub auth: Option<Auth>,
    #[serde(deserialize_with = "present")]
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
    #[serde(deserialize_with = "present")]
    pub cert: Option<String>,
    #[serde(deserialize_with = "present")]
    pub key: Option<String>,
    /// HTTP/1.1 and HTTP/2 over TLS on the port of HTTP/3. Missing in older
    /// files, which means off.
    #[serde(default)]
    pub http_tcp: bool,
    #[serde(default)]
    pub problem_details: bool,
    /// Name and value of each header that every answer gets.
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// The trusted networks and the header they write.
    #[serde(default)]
    pub proxies: Option<(Vec<String>, String)>,
}

fn default_tcp_connections() -> usize {
    1_024
}

fn default_tcp_connections_per_address() -> usize {
    256
}

fn default_max_live() -> usize {
    64
}

/// `vector2.Limits`, without the Python queue. Times are in seconds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_connections: usize,
    /// Files written before these existed get the defaults.
    #[serde(default = "default_tcp_connections")]
    pub tcp_connections: usize,
    #[serde(default = "default_tcp_connections_per_address")]
    pub tcp_connections_per_address: usize,
    pub max_streams_per_connection: u32,
    pub max_inflight: usize,
    #[serde(default = "default_max_live")]
    pub max_live: usize,
    #[serde(deserialize_with = "present")]
    pub max_memory: Option<u64>,
    #[serde(deserialize_with = "present")]
    pub tenant_inflight: Option<usize>,
    #[serde(deserialize_with = "present")]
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
    /// Digest identifying tokens that the same caller uses.
    pub rate_subject: Option<String>,
}

/// `[auth]`. Durations are in seconds.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OidcSpec {
    pub issuer: String,
    pub audience: String,
    pub algorithms: Vec<String>,
    #[serde(deserialize_with = "present")]
    pub jwks_uri: Option<String>,
    /// Relative to the project folder.
    #[serde(deserialize_with = "present")]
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
    #[serde(deserialize_with = "present")]
    pub password: Option<String>,
    pub tls: bool,
    /// Relative to the project folder.
    #[serde(deserialize_with = "present")]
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
    #[serde(deserialize_with = "present")]
    pub allow: Option<String>,
    pub essential: bool,
    /// Route caller allowance and window length in seconds.
    pub rate: Option<(u32, u32)>,
    /// Per-worker concurrency minimum, maximum and target milliseconds.
    pub adaptive: Option<(u16, u16, u32)>,
    /// Answers carry an `ETag`, and a matching request gets 304.
    #[serde(default)]
    pub etag: bool,
    /// Number of the unit, and how many requests it takes at once.
    #[serde(deserialize_with = "present")]
    pub gate: Option<(usize, usize)>,
    /// A page that this server answers.
    #[serde(deserialize_with = "present")]
    pub page: Option<PageSpec>,
    /// One row by its key, which this server answers.
    #[serde(deserialize_with = "present")]
    pub row: Option<RowSpec>,
    /// The same answer each time, such as `/openapi.json`.
    pub fixed: Option<FixedSpec>,
    /// Why an operation that is neither needs Python.
    #[serde(deserialize_with = "present")]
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
    #[serde(deserialize_with = "present")]
    pub body: Option<Json>,
    /// The version of a delete, `?version=`.
    pub query: Vec<ParamSpec>,
    /// For each body field, the tagged value when the client leaves it out.
    pub defaults: Vec<Json>,
    #[serde(deserialize_with = "present")]
    pub version_at: Option<usize>,
    #[serde(deserialize_with = "present")]
    pub exists: Option<String>,
    pub exists_params: Vec<Json>,
    /// (body field, statement, message of the 404).
    pub refs: Vec<(usize, String, String)>,
    /// (constraint, status, message), see `vector2.data.database.errors.explanations`.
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
    /// Reads the file at `path`, which must be a regular file of at most
    /// [`MAX_BYTES`], then [`Manifest::parse`].
    ///
    /// # Errors
    /// A message for the person who starts the server.
    pub fn read(path: &Path) -> Result<Self, String> {
        let cannot = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
        // Before it is opened: opening a FIFO would wait for a writer.
        if !std::fs::metadata(path).map_err(cannot)?.is_file() {
            return Err(format!(
                "{} is not a file. Give the manifest of `vector build --native`",
                path.display()
            ));
        }
        let file = std::fs::File::open(path).map_err(cannot)?;
        Self::parse(&read_most(file, MAX_BYTES).map_err(|e| match e {
            Some(e) => cannot(e),
            None => format!(
                "{} is larger than {} MiB, so it is no manifest of `vector build --native`",
                path.display(),
                MAX_BYTES >> 20
            ),
        })?)
    }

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
        let manifest: Self =
            serde_json::from_slice(body).map_err(|e| format!("the manifest is damaged: {e}"))?;
        if !FLAVORS.contains(&manifest.flavor.as_str()) {
            return Err(format!(
                "the manifest names the flavor {:?}, which is none of {}",
                manifest.flavor,
                FLAVORS.join(", ")
            ));
        }
        Ok(manifest)
    }
}

/// All of `reader`, or None as the error when it has more than `most` bytes.
fn read_most(reader: impl std::io::Read, most: u64) -> Result<Vec<u8>, Option<std::io::Error>> {
    let mut bytes = Vec::new();
    reader
        .take(most.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(Some)?;
    if bytes.len() as u64 > most {
        return Err(None);
    }
    Ok(bytes)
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
    fn refuses_missing_fields_also_those_that_may_be_null() {
        let route = r#"{"name":"A.b","method":"GET","path":"/a","public":false,"allow":"a.read",
            "essential":false,"gate":null,"page":null,"row":null,"reason":"Python"}"#;
        let body = BODY.replacen("\"routes\":[]", &format!("\"routes\":[{route}]"), 1);
        let manifest = Manifest::parse(&file(&body)).unwrap();
        assert_eq!(manifest.routes[0].allow.as_deref(), Some("a.read"));
        // Without its `allow`, the route would lose its permission check.
        for field in ["\"allow\":\"a.read\",", "\"gate\":null,", "\"row\":null,"] {
            let error = Manifest::parse(&file(&body.replacen(field, "", 1))).unwrap_err();
            assert!(error.contains("missing field"), "{field}: {error}");
        }
        for field in ["\"auth\":null,", "\"max_memory\":null,", "\"cert\":null,"] {
            let error = Manifest::parse(&file(&BODY.replacen(field, "", 1))).unwrap_err();
            assert!(error.contains("missing field"), "{field}: {error}");
        }
    }

    #[test]
    fn refuses_a_flavor_that_is_not_one() {
        for flavor in ["uat", "release"] {
            let body = BODY.replacen("\"dev\"", &format!("\"{flavor}\""), 1);
            assert_eq!(Manifest::parse(&file(&body)).unwrap().flavor, flavor);
        }
        // It names the key file of the vault.
        for flavor in ["../../etc/x", "", "Dev", "dev/"] {
            let body = BODY.replacen("\"dev\"", &format!("{flavor:?}"), 1);
            let error = Manifest::parse(&file(&body)).unwrap_err();
            assert!(error.contains("none of dev, uat, release"), "{error}");
        }
    }

    #[test]
    fn reads_a_bounded_regular_file() {
        assert_eq!(read_most(&b"abc"[..], 3).unwrap(), b"abc");
        assert!(matches!(read_most(&b"abcd"[..], 3), Err(None)));
        // Endless, as /dev/zero: refused after the limit.
        assert!(matches!(read_most(std::io::repeat(0), 1 << 20), Err(None)));
        let folder = std::env::temp_dir();
        let error = Manifest::read(&folder).unwrap_err();
        assert!(error.contains("is not a file"), "{error}");
        let path = folder.join(format!("v2-manifest-{}.manifest", std::process::id()));
        std::fs::write(&path, file(BODY)).unwrap();
        assert_eq!(Manifest::read(&path).unwrap().app, "app.py");
        std::fs::remove_file(&path).unwrap();
        let error = Manifest::read(&path).unwrap_err();
        assert!(error.contains("cannot read"), "{error}");
        #[cfg(unix)]
        {
            let error = Manifest::read(Path::new("/dev/zero")).unwrap_err();
            assert!(error.contains("is not a file"), "{error}");
        }
    }

    #[test]
    fn refuses_unknown_fields() {
        let body = BODY.replacen("\"warnings\":[]", "\"warnings\":[],\"extra\":1", 1);
        let error = Manifest::parse(&file(&body)).unwrap_err();
        assert!(error.contains("unknown field"), "{error}");
    }
}
