use std::collections::BTreeMap;

use http::Uri;
use v2_sdk::{Args, Error, Settings, settings};

pub(crate) const NAME: &str = "utcp";
pub(crate) const MAX_TOOLS: usize = 32;

#[derive(Default)]
pub(crate) struct Config {
    pub(crate) origin: String,
    pub(crate) manual_path: String,
    pub(crate) permission: String,
    pub(crate) tenant: String,
    pub(crate) token: Option<String>,
    pub(crate) tools: BTreeMap<String, String>,
}

fn invalid(message: &str) -> Error {
    Error::refused("bad_settings", format!("[utcp] {message}"))
}

fn label(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._:".contains(&byte))
}

pub(crate) fn path(text: &str) -> bool {
    text.len() <= 256
        && text.strip_prefix('/').is_some_and(|suffix| suffix.split('/').all(|piece| {
            piece != "." && piece != ".." && !piece.is_empty()
                && piece.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        }))
}

pub(crate) fn origin(text: &str) -> bool {
    if text.len() > 512 || text.ends_with('/') || text.contains(['@', '?', '#']) {
        return false;
    }
    text.parse::<Uri>().is_ok_and(|uri| uri.scheme_str() == Some("https")
        && uri.authority().is_some_and(|authority| authority.as_str().len() > 2)
        && uri.port_u16().is_none_or(|port| port == 443)
        && uri.path() == "/")
}

impl Config {
    pub(crate) fn manual(&self) -> String {
        format!("{}{}", self.origin, self.manual_path)
    }
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        let mut config = Self::default();
        for (key, value) in settings::pairs(NAME, args)? {
            let text = |value| settings::text(NAME, &key, value);
            match key.as_str() {
                "folder" | "flavor" | "entries" => {}
                "origin" => config.origin = text(value)?,
                "manual_path" => config.manual_path = text(value)?,
                "tenant" => config.tenant = text(value)?,
                "permission" => config.permission = text(value)?,
                "token" => config.token = Some(text(value)?),
                "tools" => {
                    let tools = settings::texts(NAME, &key, value)?;
                    if tools.len() > MAX_TOOLS {
                        return Err(invalid("set at most 32 tool mappings"));
                    }
                    for tool in tools {
                        let Some((name, target)) = tool.split_once('=') else {
                            return Err(invalid("tools are entries such as read=/tools/read"));
                        };
                        if !label(name) || !path(target) || config.tools.insert(name.into(), target.into()).is_some() {
                            return Err(invalid("each tool needs a unique name and a literal absolute path"));
                        }
                    }
                }
                _ => return Err(settings::unknown(NAME, &key, &["origin", "manual_path", "permission", "tenant", "token", "tools"])),
            }
        }
        if config.tools.is_empty() {
            return Ok(config);
        }
        if !origin(&config.origin) || !path(&config.manual_path) {
            return Err(invalid("set a fixed HTTPS origin and a literal manual_path"));
        }
        if !label(&config.permission) || !label(&config.tenant) {
            return Err(invalid("set the caller tenant and explicit permission"));
        }
        if config.token.as_ref().is_some_and(|token| {
            token.is_empty() || token.len() > 8192 || !token.bytes().all(|b| b.is_ascii_graphic())
        }) {
            return Err(invalid("set a valid bearer token in the vault"));
        }
        Ok(config)
    }
}
