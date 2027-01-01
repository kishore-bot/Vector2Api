//! `[oauth]` and the clients of `[oauth.clients.NAME]`.

use std::collections::BTreeMap;
use std::fmt;

use toml::{Table, Value};
use v2_sdk::{Args, Error, Settings, Val, settings};

use crate::rules::{self, Redirect};

/// Scopes that are no permission of the app. Without `openid` no ID token is given; the
/// others are taken and mean nothing here.
pub(crate) const OPENID: &str = "openid";
pub(crate) const KNOWN: [&str; 5] = ["profile", "email", "address", "phone", "offline_access"];
const MOST: usize = 64;

/// A program that may get tokens.
#[derive(Clone)]
pub(crate) struct Client {
    pub(crate) name: String,
    /// Where an answer may go. Empty: it signs in with a code on another device.
    pub(crate) redirect: Vec<Redirect>,
    pub(crate) permissions: Vec<String>,
    /// With a secret it proves who it is.
    pub(crate) secret: Option<Secret>,
    /// A program without a person: it acts for itself in this tenant.
    pub(crate) tenant: Option<String>,
}

#[derive(Clone)]
pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

pub struct Config {
    pub(crate) database: String,
    pub(crate) login_page: String,
    pub(crate) device: bool,
    pub(crate) clients: BTreeMap<String, Client>,
}

fn wrong(text: impl fmt::Display) -> Error {
    Error::refused("E_VALIDATION", text.to_string())
}

impl Settings for Config {
    fn parse(args: Args<'_>) -> Result<Self, Error> {
        Self::read(settings::pairs("oauth", args)?)
    }
}

impl Config {
    pub(crate) fn read(items: Vec<(String, Val)>) -> Result<Self, Error> {
        let mut made =
            Self { database: String::new(), login_page: String::new(), device: false, clients: BTreeMap::new() };
        let mut flavor = String::new();
        for (key, value) in items {
            match key.as_str() {
                "folder" => {}
                "flavor" => flavor = settings::text("oauth", &key, value)?,
                "database" => made.database = settings::text("oauth", &key, value)?,
                "login_page" => made.login_page = settings::text("oauth", &key, value)?,
                "device" => made.device = settings::bool("oauth", &key, &value)?,
                // A table comes as its text.
                "clients" => {
                    let text = settings::text("oauth", &key, value)?;
                    let table: Table = format!("clients = {text}")
                        .parse()
                        .map_err(|_| wrong("[oauth] clients must be sections, such as [oauth.clients.phone]"))?;
                    let Some(Value::Table(table)) = table.get("clients") else {
                        return Err(wrong("[oauth] clients must be sections, such as [oauth.clients.phone]"));
                    };
                    for (name, one) in table {
                        made.clients.insert(name.clone(), client(name, one)?);
                    }
                }
                _ => return Err(settings::unknown("oauth", &key, &["database", "login_page", "device", "clients"])),
            }
        }
        made.check(&flavor)?;
        Ok(made)
    }

    /// Whether a person takes part: then pages and cookies are needed.
    pub(crate) fn people(&self) -> bool {
        self.clients.values().any(|client| client.tenant.is_none())
    }

    fn check(&self, flavor: &str) -> Result<(), Error> {
        if self.clients.is_empty() || self.clients.len() > MOST {
            return Err(wrong("[oauth] needs 1 to 64 clients, each a section such as [oauth.clients.phone]"));
        }
        for client in self.clients.values() {
            let place = format!("[oauth.clients.{}]", client.name);
            if client.tenant.is_some() && !client.redirect.is_empty() {
                return Err(wrong(format!(
                    "{place} has tenant and redirect. A program without a person has tenant; an app with people has redirect. Make two clients"
                )));
            }
            if client.tenant.is_some() && client.secret.is_none() {
                return Err(wrong(format!("{place} acts without a person, so it needs secret = true{}", how(&client.name, flavor))));
            }
            if client.tenant.is_none() && client.redirect.is_empty() && !self.device {
                return Err(wrong(format!(
                    "{place} needs redirect = [\"https://...\"], or tenant for a program without a person, or [oauth] device = true for a device without a browser"
                )));
            }
        }
        if self.people() && !(self.login_page.starts_with('/') && rules::local(&self.login_page)) {
            return Err(wrong("[oauth] login_page is a path of this app where people sign in, such as login_page = \"/login\""));
        }
        Ok(())
    }
}

fn how(name: &str, flavor: &str) -> String {
    format!(", and the secret: vector2 secrets set oauth.{name}.secret --flavor {flavor}")
}

fn client(name: &str, value: &Value) -> Result<Client, Error> {
    let place = format!("[oauth.clients.{name}]");
    let fits = (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !fits {
        return Err(wrong(format!("{place}: use letters, digits, - and _ in the name, at most 64")));
    }
    let Value::Table(table) = value else {
        return Err(wrong(format!("{place} must be a section")));
    };
    let text = |key: &str| match table.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() && text.len() <= 200 => Ok(Some(text.clone())),
        Some(_) => Err(wrong(format!("{place} {key} must be a text"))),
    };
    let texts = |key: &str| match table.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(all)) if all.len() <= 64 => all
            .iter()
            .map(|one| one.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| wrong(format!("{place} {key} must be a list of texts"))),
        Some(_) => Err(wrong(format!("{place} {key} must be a list of texts, at most 64"))),
    };
    for key in table.keys() {
        // `vault` is put there by the engine.
        if !["redirect", "permissions", "secret", "tenant", "vault"].contains(&key.as_str()) {
            return Err(wrong(format!("{place}: {key} is not known. Use redirect, permissions, secret and tenant")));
        }
    }
    let redirect = texts("redirect")?
        .iter()
        .map(|one| Redirect::read(one).map_err(|why| wrong(format!("{place} redirect {why}"))))
        .collect::<Result<Vec<_>, _>>()?;
    let mut permissions = texts("permissions")?;
    permissions.sort();
    permissions.dedup();
    if let Some(bad) = permissions.iter().find(|one| !rules::scope_name(one)) {
        return Err(wrong(format!("{place} permissions: {bad:?} cannot be a scope. Use visible ASCII without quotes, spaces and \\")));
    }
    if let Some(bad) = permissions.iter().find(|one| *one == OPENID || KNOWN.contains(&one.as_str())) {
        return Err(wrong(format!("{place} permissions: {bad} is a word of OpenID Connect, not a permission of the app")));
    }
    let wants = match table.get("secret") {
        None | Some(Value::Boolean(false)) => false,
        Some(Value::Boolean(true)) => true,
        Some(_) => return Err(wrong(format!("{place} secret is true or false. The secret itself goes into the vault"))),
    };
    let vault = table.get("vault").and_then(Value::as_str).map(str::to_owned);
    let secret = match (wants, vault) {
        (true, Some(secret)) if (32..=1024).contains(&secret.len()) => Some(Secret(secret)),
        (true, Some(_)) => return Err(wrong(format!("{place}: the secret has 32 to 1024 characters. Make one with `openssl rand -base64 32`"))),
        (true, None) => {
            let make = format!("openssl rand -base64 32 | vector2 secrets set oauth.{name}.secret");
            return Err(wrong(format!("{place} has secret = true, but the vault has none. Run: {make}")));
        }
        (false, Some(_)) => return Err(wrong(format!("the vault has oauth.{name}.secret, but {place} does not say secret = true"))),
        (false, None) => None,
    };
    Ok(Client { name: name.to_owned(), redirect, permissions, secret, tenant: text("tenant")? })
}
