//! The section `[graphql]`. Every limit stands before any work.

use std::path::{Component, Path, PathBuf};

use v2_sdk::{Args, Error, Settings, Val, settings};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The folder of the app, from the engine.
    pub folder: String,
    /// `dev`, `uat` or `release`, from the engine.
    pub flavor: String,
    pub path: String,
    /// Whether `__schema` and `__type` answer. Not set: only in `dev`.
    pub introspection: Option<bool>,
    /// The file that `vector2 graphql schema` writes.
    pub schema: String,
    /// A folder of known documents (`*.graphql`), found by their SHA-256.
    pub documents: Option<String>,
    /// Refuse every document that is not in `documents`.
    pub only_known: bool,
    pub max_document: usize,
    pub max_tokens: usize,
    pub max_depth: usize,
    /// Fields and aliases after the fragments are spread.
    pub max_fields: usize,
    pub max_fragments: usize,
    pub max_cost: u64,
    /// What a list costs when no page argument says its size.
    pub list_cost: u64,
    /// The argument names that say the size of a page.
    pub page_arguments: Vec<String>,
    /// Routes that one document may run.
    pub max_calls: usize,
    /// Reads of one document that run at once.
    pub parallel: usize,
    /// The most bytes of one answer.
    pub max_answer: usize,
    /// Seconds for all routes of one document.
    pub time_limit: u64,
    /// The most operations of one socket that run at once.
    pub max_subscriptions: usize,
    /// The most bytes of one message of a client on a socket.
    pub max_message: usize,
    /// Seconds a client has to send `connection_init`.
    pub init_timeout: u64,
    /// Seconds one subscription runs before it has to be opened again.
    pub max_subscription_time: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            folder: ".".into(),
            flavor: "release".into(),
            path: "/graphql".into(),
            introspection: None,
            schema: "schema.graphql".into(),
            documents: None,
            only_known: false,
            max_document: 64 * 1024,
            max_tokens: 4096,
            max_depth: 10,
            max_fields: 500,
            max_fragments: 50,
            max_cost: 10_000,
            list_cost: 20,
            page_arguments: ["limit", "first", "page_size"].map(String::from).to_vec(),
            max_calls: 20,
            parallel: 8,
            max_answer: 4 << 20,
            time_limit: 30,
            max_subscriptions: 10,
            max_message: 128 * 1024,
            init_timeout: 10,
            max_subscription_time: 3600,
        }
    }
}

fn refuse(message: impl std::fmt::Display) -> Error {
    Error::refused("bad_settings", format!("[graphql] {message}"))
}

/// A path inside the app, such as `schema.graphql` or `graphql/documents`.
fn inside(key: &str, value: Val) -> Result<String, Error> {
    let text = settings::text("graphql", key, value)?;
    let inside = Path::new(&text).components().all(|part| matches!(part, Component::Normal(_)));
    match inside {
        true => Ok(text),
        false => Err(refuse(format_args!("{key} must be a path inside the app, without .. or a leading /"))),
    }
}

fn count(key: &str, value: &Val, most: i64) -> Result<usize, Error> {
    let number = settings::int("graphql", key, value, 1..=most)?;
    Ok(usize::try_from(number).unwrap_or(1))
}

impl Config {
    pub(crate) fn from_pairs(pairs: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut config = Self::default();
        for (key, value) in pairs {
            let name = key.as_str();
            match name {
                "folder" => config.folder = settings::text("graphql", name, value)?,
                "flavor" => config.flavor = settings::text("graphql", name, value)?,
                "path" => {
                    let path = settings::text("graphql", name, value)?;
                    if !path.starts_with('/') || path.contains(['{', '}', '?', '#']) {
                        return Err(refuse("path must start with / and have no { }, ? or #"));
                    }
                    config.path = path;
                }
                "introspection" => config.introspection = Some(settings::bool("graphql", name, &value)?),
                "schema" => config.schema = inside(name, value)?,
                "documents" => config.documents = Some(inside(name, value)?),
                "only_known" => config.only_known = settings::bool("graphql", name, &value)?,
                "max_document" => config.max_document = count(name, &value, 1 << 20)?,
                "max_tokens" => config.max_tokens = count(name, &value, 100_000)?,
                "max_depth" => config.max_depth = count(name, &value, 32)?,
                "max_fields" => config.max_fields = count(name, &value, 5000)?,
                "max_fragments" => config.max_fragments = count(name, &value, 200)?,
                "max_cost" => config.max_cost = count(name, &value, 1_000_000_000)? as u64,
                "list_cost" => config.list_cost = count(name, &value, 10_000)? as u64,
                "page_arguments" => config.page_arguments = settings::texts("graphql", name, value)?,
                // One document must not take most of the calls of modules of a worker (512).
                "max_calls" => config.max_calls = count(name, &value, 64)?,
                "parallel" => config.parallel = count(name, &value, 32)?,
                "max_answer" => config.max_answer = count(name, &value, 64 << 20)?,
                "time_limit" => config.time_limit = count(name, &value, 3600)? as u64,
                // Each subscription takes one of the 256 streams of a worker.
                "max_subscriptions" => config.max_subscriptions = count(name, &value, 64)?,
                "max_message" => config.max_message = count(name, &value, 4 << 20)?,
                "init_timeout" => config.init_timeout = count(name, &value, 300)? as u64,
                "max_subscription_time" => config.max_subscription_time = count(name, &value, 86_400)? as u64,
                _ => {
                    return Err(settings::unknown(
                        "graphql",
                        name,
                        &[
                            "path", "introspection", "schema", "documents", "only_known", "max_document",
                            "max_tokens", "max_depth", "max_fields", "max_fragments", "max_cost", "list_cost",
                            "page_arguments", "max_calls", "parallel", "max_answer", "time_limit",
                            "max_subscriptions", "max_message", "init_timeout", "max_subscription_time",
                        ],
                    ));
                }
            }
        }
        if config.only_known && config.documents.is_none() {
            return Err(refuse("only_known = true needs documents = \"FOLDER\" with the known documents"));
        }
        Ok(config)
    }

    pub(crate) fn introspects(&self) -> bool {
        self.introspection.unwrap_or(self.flavor == "dev")
    }

    /// The most bytes of one request: the document and as much for the variables.
    pub(crate) fn max_body(&self) -> usize {
        self.max_document * 2
    }

    pub(crate) fn documents_folder(&self) -> Option<PathBuf> {
        self.documents.as_ref().map(|folder| Path::new(&self.folder).join(folder))
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::from_pairs(settings::pairs("graphql", args)?)
    }
}
