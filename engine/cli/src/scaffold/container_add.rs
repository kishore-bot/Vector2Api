//! `vector2 new container`: the same files for an app that is there, from what
//! its `vector.toml`, `secrets.toml` and `--app` say. A file that is there stays.

use std::path::Path;

use toml::{Table, Value};

use super::container::{NO_CERTIFICATE, Setup, files};
use super::write;
use crate::Target;
use crate::edit::file;

/// What `new container` made.
#[derive(Debug)]
pub struct Added {
    pub files: Vec<String>,
    pub left: Vec<String>,
    pub setup: Setup,
}

/// Small letters and digits, with single `.`, `_` or `-` between them.
fn image_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    !name.is_empty() && name.len() <= 100 && name.split(['.', '_', '-']).all(|part| {
        !part.is_empty() && part.chars().all(plain)
    })
}

/// A path that can stand in a command line and in the files without quotes.
fn safe(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_./-:".contains(c))
}

/// A section as release reads it: the base, with what the flavor changes.
fn release(table: &Table, section: &str) -> Table {
    let mut values = table.get(section).and_then(Value::as_table).cloned().unwrap_or_default();
    let changes = table.get("flavors").and_then(|all| all.get("release")?.get(section)?.as_table());
    for (key, value) in changes.into_iter().flatten() {
        values.insert(key.clone(), value.clone());
    }
    values
}

fn path_of(table: &Table, key: &str, section: &str) -> Result<Option<String>, String> {
    match table.get(key).and_then(Value::as_str) {
        None => Ok(None),
        Some(path) if safe(path) && !path.contains(':') && !path.contains("..") => Ok(Some(path.to_owned())),
        Some(path) => Err(format!(
            "vector.toml [{section}] {key} = {path:?}: use a path of letters, digits, _ - . and /, \
             without .. for the container. Nothing was changed"
        )),
    }
}

fn service_names(table: &Table) -> Result<Vec<String>, String> {
    let kind = table.get("shape").and_then(|shape| shape.get("kind")?.as_str());
    if kind != Some("services") {
        return Ok(Vec::new());
    }
    let names: Vec<String> = table
        .get("services")
        .and_then(Value::as_table)
        .map(|all| all.keys().cloned().collect())
        .unwrap_or_default();
    let letter = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    match names.iter().find(|name| name.is_empty() || name.len() > 63 || !name.chars().all(letter)) {
        Some(name) => Err(format!(
            "vector.toml [services.{name}]: use small letters, digits and - in the name. Nothing was changed"
        )),
        None => Ok(names),
    }
}

/// The word of the app for `run`, inside its folder. `None`: `app.py`.
fn word_of(target: &Target) -> Result<Option<String>, String> {
    let source = match target.is_file() {
        true => Path::new(&target.source)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default(),
        false => &target.source,
    };
    let word = match &target.name {
        Some(name) => format!("{source}:{name}"),
        None if source == "app.py" => return Ok(None),
        None => source.to_owned(),
    };
    match safe(&word) {
        true => Ok(Some(word)),
        false => Err(format!("{word:?} cannot stand in a Containerfile. Rename the file")),
    }
}

/// Reads the app of the folder `root` as far as the files need it.
fn read_app(root: &Path, target: &Target, python: (u8, u8), left: &mut Vec<String>) -> Result<Setup, String> {
    let config = root.join("vector.toml");
    let text = match write::is_file(&config)? {
        true => file::read_optional(&config)?.unwrap_or_default(),
        false => String::new(),
    };
    let table: Table = text
        .parse()
        .map_err(|error: toml::de::Error| format!("vector.toml is not valid TOML: {}", error.message()))?;
    let folder = root.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let given = table.get("app").and_then(|app| app.get("name")?.as_str()).unwrap_or_default();
    let image = [given, folder].into_iter().find(|name| image_name(name)).unwrap_or("app");
    let mut setup = Setup::new_app(image, false, python);
    setup.services = service_names(&table)?;
    setup.target = word_of(target)?;
    let server = release(&table, "server");
    setup.port = server
        .get("port")
        .and_then(Value::as_integer)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .unwrap_or(8443);
    setup.http_tcp = server.get("http_tcp").and_then(Value::as_bool).unwrap_or(false);
    let cert = path_of(&server, "cert", "server")?;
    let key = path_of(&server, "key", "server")?;
    match (cert, key) {
        (Some(cert), Some(key)) => (setup.cert, setup.key) = (cert, key),
        _ => left.push(NO_CERTIFICATE.into()),
    }
    if let Some(certs) = path_of(&release(&table, "remote"), "certs", "remote")? {
        setup.service_certs = certs;
    }
    let secrets = root.join("secrets.toml");
    if write::is_file(&secrets)? {
        let held = file::read_optional(&secrets)?.unwrap_or_default();
        setup.sealed = held.parse::<Table>().is_ok_and(|all| all.contains_key("release"));
    }
    if setup.services.len() > 1 {
        left.push(
            "give each service its address for release: [flavors.release.services.NAME] with \
             features and url = \"https://NAME:9443\" (see compose.yaml)"
                .into(),
        );
    }
    Ok(setup)
}

/// `vector2 new container` in the app folder `root`. A file that is there stays.
///
/// # Errors
/// There is no app, a value cannot stand in the files (then nothing was
/// written), or a write failed.
pub fn new_container(root: &Path, target: &Target, python: (u8, u8)) -> Result<Added, String> {
    let app = root.join(Path::new(&target.source).file_name().unwrap_or_default());
    if target.is_file() && !write::is_file(&app)? {
        return Err(format!(
            "there is no {}. Run it in the folder of the app, or give --app FILE",
            app.display()
        ));
    }
    let mut left = Vec::new();
    let setup = read_app(root, target, python, &mut left)?;
    let mut new = Vec::new();
    for (path, text) in files(&setup) {
        if write::is_file(&root.join(&path))? {
            let why = match path.as_str() {
                ".dockerignore" => ": see that it holds back keys, .env files, databases and .venv",
                _ => "",
            };
            left.push(format!("{path} is already there and was left as it is{why}"));
        } else {
            new.push((path, text));
        }
    }
    let files = write::create(root, &new)?;
    if !write::is_file(&root.join("pyproject.toml"))? {
        left.push("the build needs a pyproject.toml whose [project] dependencies name vector2api".into());
    }
    Ok(Added { files, left, setup })
}
