//! `[cors]` and `[compression]`, with the rules of 1.0.0.

use v2_core::{StartupError, refuse};
use v2_schema::Type;

use crate::file::Config;
use crate::settings::{TEXT, number, optional};

type Result<T> = std::result::Result<T, StartupError>;

/// The codings that can be asked for, best first.
pub const CODINGS: [&str; 3] = ["zstd", "br", "gzip"];

/// `[cors]`. Off until `origins` lists something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorsSettings {
    /// Exact origins in lower case, or `*` alone.
    pub origins: Vec<String>,
    /// None: not set, so the engine takes the methods of the routes.
    pub methods: Option<Vec<String>>,
    /// Lower case. None: not set.
    pub headers: Option<Vec<String>>,
    pub expose: Vec<String>,
    pub credentials: bool,
    pub max_age: u32,
}

impl CorsSettings {
    pub fn any_origin(&self) -> bool {
        self.origins.iter().any(|origin| origin == "*")
    }
}

/// `[compression]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionSettings {
    pub enabled: bool,
    /// Smaller bodies are sent as they are.
    pub threshold: usize,
    /// In the order of preference.
    pub codings: Vec<String>,
}

impl Default for CompressionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 1024,
            codings: CODINGS.map(String::from).to_vec(),
        }
    }
}

fn names(most: usize) -> Type {
    Type::List {
        item: Box::new(TEXT),
        min_len: 0,
        max_len: most,
        unique: false,
    }
}

impl Config {
    /// `[cors]`, checked. None when no origin is listed.
    ///
    /// # Errors
    /// A value is not an exact origin, a method or a header name, or `*` is
    /// mixed with origins or with credentials.
    pub fn cors(&mut self) -> Result<Option<CorsSettings>> {
        let fields = vec![
            optional("origins", names(64), "[]"),
            optional("methods", names(16), "null"),
            optional("headers", names(32), "null"),
            optional("expose", names(32), "[]"),
            optional("credentials", Type::Bool, "false"),
            optional("max_age", number(0, 86_400), "600"),
        ];
        let mut values = self.fields("cors", "CorsSettings", fields)?;
        let listed = values.texts().unwrap_or_default();
        let methods = values.texts();
        let headers = values.texts();
        let expose = values.texts().unwrap_or_default();
        let credentials = values.flag().unwrap_or(false);
        let max_age = values.number().unwrap_or(600);

        let mut origins: Vec<String> = Vec::with_capacity(listed.len());
        for origin in &listed {
            let origin = match origin.as_str() {
                "*" => "*".to_owned(),
                other => valid_origin(other)?,
            };
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }
        let any = origins.iter().any(|origin| origin == "*");
        if any && origins.len() > 1 {
            refuse!("vector.toml [cors]: `*` cannot be listed with other origins. Use one or the other");
        }
        if any && credentials {
            refuse!("vector.toml [cors]: `*` cannot be used with credentials = true. Name the origins");
        }
        let methods = methods.map(valid_methods).transpose()?;
        let headers = headers
            .map(|names| valid_headers("headers", names))
            .transpose()?
            .map(|names| names.iter().map(|name| name.to_ascii_lowercase()).collect());
        let expose = valid_headers("expose", expose)?;
        Ok((!origins.is_empty()).then_some(CorsSettings {
            origins,
            methods,
            headers,
            expose,
            credentials,
            max_age,
        }))
    }

    /// `[compression]`. None when the file has no such section.
    ///
    /// # Errors
    /// A coding is unknown or listed twice.
    pub fn compression(&mut self) -> Result<Option<CompressionSettings>> {
        if !self.has("compression") {
            return Ok(None);
        }
        let usual = CompressionSettings::default();
        let fields = vec![
            optional("enabled", Type::Bool, "true"),
            optional("threshold", number(0, 16_777_216), "1024"),
            optional("codings", names(3), "[\"zstd\",\"br\",\"gzip\"]"),
        ];
        let mut values = self.fields("compression", "CompressionSettings", fields)?;
        let enabled = values.flag().unwrap_or(usual.enabled);
        let threshold = values.number().unwrap_or(usual.threshold);
        let codings = values.texts().unwrap_or(usual.codings);
        let unknown = codings.iter().any(|one| !CODINGS.contains(&one.as_str()));
        let twice = codings
            .iter()
            .enumerate()
            .any(|(at, one)| codings[..at].contains(one));
        if unknown || twice {
            refuse!(
                "vector.toml [compression].codings must be unique names from {}",
                CODINGS.join(", ")
            );
        }
        Ok(Some(CompressionSettings {
            enabled,
            threshold,
            codings,
        }))
    }
}

/// The origin in its one form: lower case, no path, no trailing slash.
pub(crate) fn valid_origin(origin: &str) -> Result<String> {
    let lower = origin.to_ascii_lowercase();
    let plain = origin.bytes().all(|b| b.is_ascii_graphic() && b != b'*');
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    let host = rest.map(|rest| rest.strip_suffix('/').unwrap_or(rest));
    if !plain || !host.is_some_and(valid_authority) {
        refuse!(
            "vector.toml [cors].origins has '{origin}'. Use exact origins such as \
             https://app.example.com, with no path and no wildcard"
        );
    }
    Ok(lower.strip_suffix('/').unwrap_or(&lower).to_owned())
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`: no user, path, query or fragment.
fn valid_authority(text: &str) -> bool {
    if text.contains(['/', '?', '#', '@', '\\']) {
        return false;
    }
    let (host, port) = match text.strip_prefix('[') {
        Some(inside) => match inside.split_once(']') {
            Some((host, "")) => (host, None),
            Some((host, after)) => match after.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None => return false,
            },
            None => return false,
        },
        None => match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        },
    };
    let number = |port: &str| {
        port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|p| p != 0)
    };
    !host.is_empty() && port.is_none_or(number)
}

fn valid_methods(methods: Vec<String>) -> Result<Vec<String>> {
    let mut clean: Vec<String> = Vec::with_capacity(methods.len());
    for method in methods {
        let named = (1..=16).contains(&method.len()) && method.bytes().all(|b| b.is_ascii_uppercase());
        if !named {
            refuse!("vector.toml [cors].methods has '{method}'. Use HTTP method names such as GET");
        }
        if !clean.contains(&method) {
            clean.push(method);
        }
    }
    Ok(clean)
}

fn valid_headers(key: &str, headers: Vec<String>) -> Result<Vec<String>> {
    for name in &headers {
        let plain = (1..=128).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !plain {
            refuse!("vector.toml [cors].{key} has '{name}'. Use plain header names");
        }
    }
    Ok(headers)
}

#[cfg(test)]
mod tests;
