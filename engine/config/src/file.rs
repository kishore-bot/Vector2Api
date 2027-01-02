//! The file, seen with the eyes of one flavor.

use std::path::{Path, PathBuf};
use std::{fs, io};

use serde_json::Value as Json;
use toml::{Table, Value as Toml};
use v2_core::{StartupError, refuse};
use v2_schema::{Data, Type, parse_json};

use crate::vault::Vault;
use crate::{FLAVORS, redact};

pub const FILE: &str = "vector.toml";
/// Read by the engine itself, never through a class of the application.
pub(crate) const RESERVED: [&str; 13] = [
    "advisor",
    "app",
    "compression",
    "cors",
    "flavors",
    "imports",
    "limits",
    "pools",
    "pulse",
    "security",
    "server",
    "shape",
    "services",
];

type Result<T> = std::result::Result<T, StartupError>;

/// What reads one section.
#[derive(Debug, Clone)]
pub struct SectionType {
    /// The name of the class, for messages.
    pub class: String,
    /// `Type::Object`: one field for each key.
    pub ty: Type,
    /// The names of the fields that come from `secrets.toml`.
    pub secrets: Vec<Box<str>>,
}

impl SectionType {
    pub(crate) fn fields(&self) -> &[v2_schema::Field] {
        match &self.ty {
            Type::Object(fields) => fields,
            _ => &[],
        }
    }

    /// Whether the file must name a value. A secret has its own place.
    fn needs_values(&self) -> bool {
        let mut fields = self.fields().iter();
        fields.any(|field| field.required && !self.secrets.contains(&field.name))
    }
}

pub struct Config {
    pub flavor: String,
    /// The folder of `vector.toml`. Paths in the file are relative to it.
    pub folder: PathBuf,
    /// Whether there is a `vector.toml`.
    exists: bool,
    pub(crate) base: Table,
    pub(crate) all_changes: Table,
    pub(crate) vault: Option<Vault>,
    /// Secrets must exist, but are not opened. Most commands only look at an
    /// application, and then nobody needs the key.
    pub(crate) sealed: bool,
    /// The sections that were read, in that order.
    pub(crate) used: Vec<(String, SectionType)>,
    /// `[limits]` as the code of the application sets them.
    pub(crate) limits_in_code: Option<crate::LimitSettings>,
    /// Sections read as raw settings of a module, which no class describes.
    pub(crate) claimed: Vec<String>,
}

impl Config {
    /// Reads the `vector.toml` in `folder`. A missing file is an empty one.
    pub fn open(folder: &Path, flavor: &str, sealed: bool) -> Result<Self> {
        let path = folder.join(FILE);
        let (exists, text) = match fs::read_to_string(&path) {
            Ok(text) => (true, text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (false, String::new()),
            Err(error) => refuse!("cannot read {}: {error}", path.display()),
        };
        check_flavor(flavor)?;
        let vault = Vault::open(folder, flavor)?;
        Self::build(&text, folder, exists, flavor, Some(vault), sealed)
    }

    /// For a test: `text` is the whole file, and it holds the secrets too.
    pub fn of_text(text: &str, flavor: &str) -> Result<Self> {
        check_flavor(flavor)?;
        Self::build(text, Path::new(""), true, flavor, None, false)
    }

    fn build(
        text: &str,
        folder: &Path,
        exists: bool,
        flavor: &str,
        vault: Option<Vault>,
        sealed: bool,
    ) -> Result<Self> {
        let mut base: Table = text
            .parse()
            .map_err(|error: toml::de::Error| bad_toml(FILE, text, &error))?;
        let changes = match base.remove("flavors") {
            None => Table::new(),
            Some(Toml::Table(table)) => table,
            Some(_) => refuse!("{FILE}: flavors must be a table"),
        };
        for (name, sections) in &changes {
            let Toml::Table(sections) = sections else {
                refuse!("{FILE}: flavors.{name} must be in a section, such as [app]");
            };
            if !FLAVORS.contains(&&**name) {
                refuse!(
                    "{FILE}: [flavors.{name}] is unknown. Use {}",
                    FLAVORS.join(", ")
                );
            }
            only_tables(sections, &format!("flavors.{name}."))?;
        }
        only_tables(&base, "")?;
        Ok(Self {
            flavor: flavor.into(),
            folder: folder.into(),
            exists,
            base,
            all_changes: changes,
            vault,
            sealed,
            used: Vec::new(),
            limits_in_code: None,
            claimed: Vec::new(),
        })
    }

    /// The same file for another flavor, with the same sections checked.
    pub fn for_flavor(&self, flavor: &str) -> Result<Self> {
        check_flavor(flavor)?;
        let vault = match &self.vault {
            Some(_) => Some(Vault::open(&self.folder, flavor)?),
            None => None,
        };
        let mut other = Self {
            flavor: flavor.into(),
            folder: self.folder.clone(),
            exists: self.exists,
            base: self.base.clone(),
            all_changes: self.all_changes.clone(),
            vault,
            sealed: true,
            used: Vec::new(),
            limits_in_code: self.limits_in_code.clone(),
            claimed: self.claimed.clone(),
        };
        for (section, ty) in &self.used {
            other.read(section, ty)?;
        }
        Ok(other)
    }

    /// This flavor, and those that one of the files names.
    pub fn flavors(&self) -> Vec<String> {
        let mut found = vec![self.flavor.clone()];
        let secret = self.vault.iter().flat_map(Vault::flavors);
        for name in self.all_changes.keys().map(String::as_str).chain(secret) {
            if !found.iter().any(|known| known == name) {
                found.push(name.into());
            }
        }
        found
    }

    pub(crate) fn changes(&self, section: &str) -> Option<&Table> {
        self.all_changes
            .get(&self.flavor)?
            .get(section)?
            .as_table()
            .filter(|table| !table.is_empty())
    }

    /// The values of a section for this flavor. None when no file names it.
    pub(crate) fn values(&self, section: &str) -> Option<Table> {
        let base = self.base.get(section).and_then(Toml::as_table);
        let named = |flavor: &Toml| flavor.get(section).is_some();
        let changed = self.all_changes.get(&self.flavor).is_some_and(named);
        if base.is_none() && !changed {
            return None;
        }
        let mut values = base.cloned().unwrap_or_default();
        for (key, value) in self.changes(section).into_iter().flatten() {
            values.insert(key.clone(), value.clone());
        }
        Some(values)
    }

    pub fn has(&self, section: &str) -> bool {
        self.values(section).is_some()
    }

    /// One section, checked. The data has the fields of the type in order. A
    /// field that no file names is `None`, and its default counts.
    pub fn read(&mut self, section: &str, ty: &SectionType) -> Result<Data> {
        if let Some((_, other)) = self.used.iter().find(|(name, _)| name == section) {
            if other.class != ty.class {
                refuse!(
                    "{} and {} both read [{section}]. Keep one of them.",
                    other.class,
                    ty.class
                );
            }
        } else {
            self.used.push((section.into(), ty.clone()));
        }
        if !self.exists && ty.needs_values() {
            refuse!("{} needs [{section}], but there is no {FILE}", ty.class);
        }
        let place = match self.changes(section) {
            Some(_) => format!("{FILE} [{section}] for {}", self.flavor),
            None => format!("{FILE} [{section}]"),
        };
        let mut values = serde_json::Map::new();
        for (key, value) in self.values(section).unwrap_or_default() {
            let value = json(value).ok_or_else(|| {
                StartupError::new(format!("{place}: {key} must be a finite number"))
            })?;
            values.insert(key, value);
        }
        self.add_secrets(section, ty, &mut values)?;
        let body = Json::Object(values).to_string();
        parse_json(&ty.ty, body.as_bytes()).map_err(|problems| {
            let lines: Vec<String> = problems
                .iter()
                .map(|problem| {
                    let field = match &*problem.field {
                        "" => section,
                        field => field,
                    };
                    format!("{field}: {}", problem.message)
                })
                .collect();
            StartupError::new(format!("{place}: {}", lines.join("; ")))
        })
    }

    fn add_secrets(
        &self,
        section: &str,
        ty: &SectionType,
        values: &mut serde_json::Map<String, Json>,
    ) -> Result<()> {
        for field in &ty.secrets {
            let name = format!("{section}.{field}");
            let Some(vault) = &self.vault else {
                if let Some(Json::String(value)) = values.get(&**field) {
                    redact::hide(value);
                }
                continue;
            };
            let flavor = &self.flavor;
            if values.contains_key(&**field) {
                refuse!(
                    "{FILE} has {name} in the open. Remove it, change it where it is used, and \
                     store the new one with `vector2 secrets set {name} --flavor {flavor}`"
                );
            }
            if vault.has(&name) {
                let value = if self.sealed {
                    // Long enough for any limit that a secret has.
                    "x".repeat(64)
                } else {
                    vault.get(&name)?
                };
                if !self.sealed {
                    redact::hide(&value);
                }
                values.insert(field.to_string(), Json::String(value));
            } else if ty.fields().iter().any(|f| f.name == *field && f.required) {
                refuse!(
                    "{} needs the secret {name}. Use `vector2 secrets set {name} --flavor {flavor}`",
                    ty.class
                );
            }
        }
        Ok(())
    }

    /// Refuses a section that nothing reads.
    pub fn refuse_unused(&self) -> Result<()> {
        let changed = self.all_changes.get(&self.flavor).and_then(Toml::as_table);
        for section in self
            .base
            .keys()
            .chain(changed.into_iter().flat_map(Table::keys))
        {
            if section == crate::advisor::SECTION {
                // Read by `vector2 advise` only; a wrong word stops the start all the same.
                self.advisor()?;
                continue;
            }
            let claimed = self.claimed.iter().any(|name| name == section);
            let used = self.used.iter().any(|(name, _)| name == section);
            if section == crate::build::SECTION && !used {
                // Read by `vector2 build` only, as the one above.
                self.build_settings()?;
                continue;
            }
            if !claimed && !used {
                refuse!(
                    "{FILE} has [{section}], but nothing uses it. Remove it, or give the app a \
                     class with @settings(\"{section}\")"
                );
            }
        }
        Ok(())
    }

    /// Marks a section as read by hand, so it is not refused as unused.
    pub(crate) fn claim(&mut self, section: &str) {
        if !self.claimed.iter().any(|name| name == section) {
            self.claimed.push(section.into());
        }
    }

    /// Secrets of this flavor that no section reads.
    pub fn unused_secrets(&self) -> Vec<String> {
        let read = |name: &str| {
            self.used.iter().any(|(section, ty)| {
                ty.secrets
                    .iter()
                    .any(|field| name == format!("{section}.{field}"))
            })
        };
        let names = self.vault.iter().flat_map(Vault::names);
        // `vector2 advise` reads its own, outside of the app.
        let names = names.filter(|name| !name.starts_with("advisor."));
        names.filter(|name| !read(name)).map(Into::into).collect()
    }
}

/// Whether a class of the application may read this section.
pub fn free_section(name: &str) -> bool {
    let mut letters = name.chars();
    let word = letters
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && letters.all(|c| c.is_ascii_alphanumeric() || c == '_');
    word && !RESERVED.contains(&name)
}

fn check_flavor(flavor: &str) -> Result<()> {
    if !FLAVORS.contains(&flavor) {
        refuse!("there is no flavor '{flavor}'. Use {}", FLAVORS.join(", "));
    }
    Ok(())
}

fn only_tables(table: &Table, place: &str) -> Result<()> {
    for (key, value) in table {
        if !value.is_table() {
            refuse!("{FILE}: {place}{key} must be in a section, such as [app]");
        }
    }
    Ok(())
}

/// Says where the mistake is, without the text around it: that may be a secret.
pub(crate) fn bad_toml(file: &str, text: &str, error: &toml::de::Error) -> StartupError {
    let at = error.span().map_or(0, |span| span.start).min(text.len());
    let line = text.as_bytes()[..at]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1;
    // A path of Windows, copied as it is: `\` begins a sign in "...".
    let of_line = text.lines().nth(line - 1).unwrap_or_default();
    let hint = match of_line.find('"').zip(of_line.find('\\')) {
        Some((quote, slash)) if quote < slash => ". Inside \"...\" write a path with /, or put it in '...'",
        _ => "",
    };
    StartupError::new(format!("{file}:{line}: Invalid TOML{hint}"))
}

/// Dates and times become text, as in a request body. None: not a finite number.
pub(crate) fn json(value: Toml) -> Option<Json> {
    Some(match value {
        Toml::String(text) => Json::String(text),
        Toml::Integer(number) => number.into(),
        Toml::Float(number) => Json::Number(serde_json::Number::from_f64(number)?),
        Toml::Boolean(flag) => flag.into(),
        Toml::Datetime(time) => Json::String(time.to_string()),
        Toml::Array(items) => Json::Array(items.into_iter().map(json).collect::<Option<_>>()?),
        Toml::Table(table) => Json::Object(
            table
                .into_iter()
                .map(|(key, value)| Some((key, json(value)?)))
                .collect::<Option<_>>()?,
        ),
    })
}
