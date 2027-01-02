//! `module.toml`: what an installed module is called, and what it needs and gives.

use std::fs;
use std::path::Path;

use crate::error::LoadError;
use crate::manifest_auth::{self, AuthSpec};
use crate::manifest_door::{self, DoorSpec};
use crate::manifest_provides::{self, Provides};
use crate::manifest_routes::{self, WebRoute};
use crate::manifest_sessions;
use crate::uses::{self, UseSpec};

/// The file that describes an installed module, next to its library.
pub const FILE: &str = "module.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The install name, which is also the folder name.
    pub name: String,
    pub about: String,
    /// `planned`, `trial` or `ready`.
    pub state: String,
    /// Module names, or services such as `db.run/1`.
    pub needs: Vec<String>,
    /// Services this module gives, such as `db.run/1`.
    pub gives: Vec<String>,
    /// Names of settings that are secrets. Each one is read from the vault, under
    /// the name of its section (`db.password`), and never from `vector.toml`.
    pub secrets: Vec<String>,
    /// `entries = true`: `[NAME]` and `[NAME.X]` are entries of the module without
    /// a `kind`.
    pub entries: bool,
    /// `app_file = true`: the module works only with an app that reads its
    /// `vector.toml`, because it looks into that file itself.
    pub app_file: bool,
    /// `caller = true`: the module wants the verified caller of each request, so
    /// the app keeps an asker for each one. Off by default; costs nothing when off.
    pub caller: bool,
    /// `service = true`: in a split app the module gets the setting `service`, the
    /// name of the service that runs here, because its tables may be shared.
    pub service: bool,
    /// Settings that each service of a split app has for itself: `receive` may be
    /// written as `[NAME.receive_of] SERVICE = [...]`. The module gets `receive`.
    pub of_service: Vec<String>,
    /// Names of sub-tables whose entries may each have a secret: with `clients`, the
    /// secret `NAME.X.secret` of the vault is put into `[NAME.clients.X]`.
    pub secrets_in: Vec<String>,
    /// Services that other modules may use, but that the app may not call by name.
    pub private: Vec<String>,
    /// `library = false`: a module with Python declarations only. It has no library,
    /// is never opened, and satisfies the needs that name it.
    pub library: bool,
    /// The `[[commands]]` of the module: words that `vector2 NAME` runs in the app.
    pub commands: Vec<crate::manifest_commands::CommandSpec>,
    /// `[[routes]]`: web paths that a service of this module answers.
    pub routes: Vec<WebRoute>,
    /// `[door]`: a step before and after a marked handler of the app.
    pub door: Option<DoorSpec>,
    /// `[[provides]]`: classes whose objects the engine gives to who asks.
    pub provides: Vec<Provides>,
    /// `[auth]`: the module says who the caller of a request is.
    pub auth: Option<AuthSpec>,
    /// A service that the engine calls once at each start of the server.
    pub ready: Option<String>,
    /// A service that the engine calls once before the `on_open` hooks, for the
    /// server and for a command.
    pub prepare: Option<String>,
    /// A service that gives more `[[routes]]` when the server is made.
    pub paths: Option<String>,
    /// `uses`: the services of other modules that this one asks. The library gets
    /// them in this order.
    pub uses: Vec<UseSpec>,
}

/// Reads `module.toml` in `folder`. The name must be the name of the folder.
pub fn read(folder: &Path) -> Result<Manifest, LoadError> {
    let name = folder.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    if !folder.is_dir() {
        return Err(LoadError::NotInstalled { name: name.into() });
    }
    let place = folder.join(FILE).display().to_string();
    let text = fs::read_to_string(folder.join(FILE)).map_err(|error| LoadError::Manifest {
        place: place.clone(),
        message: format!("cannot be read ({error}). The module is broken; install it again."),
    })?;
    let manifest = parse(&text, &place)?;
    if manifest.name != name {
        return Err(LoadError::Manifest {
            place,
            message: format!(
                "the name is {}, but the folder is {name}. Rename one of them.",
                manifest.name
            ),
        });
    }
    Ok(manifest)
}

/// Reads the text of `module.toml`. `place` is only used in messages.
pub fn parse(text: &str, place: &str) -> Result<Manifest, LoadError> {
    let fail = |message: String| LoadError::Manifest {
        place: place.into(),
        message,
    };
    let root: toml::Table = text
        .parse()
        .map_err(|error| fail(format!("is not valid TOML: {error}")))?;
    let table = root
        .get("module")
        .and_then(|value| value.as_table())
        .ok_or_else(|| fail("needs a [module] table. Put name, about and the rest under [module].".into()))?;
    let string = |key: &str| -> Result<Option<String>, LoadError> {
        match table.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .map(|text| Some(text.to_owned()))
                .ok_or_else(|| fail(format!("{key} must be a text"))),
        }
    };
    let list = |key: &str| -> Result<Vec<String>, LoadError> {
        let Some(value) = table.get(key) else {
            return Ok(Vec::new());
        };
        let items = value
            .as_array()
            .ok_or_else(|| fail(format!("{key} must be a list of texts")))?;
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| fail(format!("{key} must be a list of texts")))
            })
            .collect()
    };
    let name = string("name")?.ok_or_else(|| fail("has no name. Add name = \"...\".".into()))?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(fail(format!(
            "the name {name} must be lowercase letters, digits or _"
        )));
    }
    let flag = |key: &str, default: bool| -> Result<bool, LoadError> {
        match table.get(key) {
            None => Ok(default),
            Some(value) => value
                .as_bool()
                .ok_or_else(|| fail(format!("{key} must be true or false"))),
        }
    };
    let state = string("state")?.unwrap_or_else(|| "ready".into());
    if !matches!(state.as_str(), "planned" | "trial" | "ready") {
        return Err(fail(format!(
            "state {state} is not planned, trial or ready"
        )));
    }
    let gives = list("gives")?;
    let private = list("private")?;
    let library = flag("library", true)?;
    if !library {
        for (key, set) in [
            ("gives", !gives.is_empty()),
            ("secrets", !list("secrets")?.is_empty()),
            ("caller", flag("caller", false)?),
            ("service", flag("service", false)?),
            ("entries", flag("entries", false)?),
            ("app_file", flag("app_file", false)?),
            ("private", !private.is_empty()),
            ("uses", table.contains_key("uses")),
            ("auth", root.contains_key("auth")),
        ] {
            if set {
                return Err(fail(format!(
                    "library = false, but {key} is set. A module without a library gives no service; remove {key}."
                )));
            }
        }
    }
    if let Some(service) = gives.iter().find(|service| service.starts_with("engine.")) {
        return Err(fail(format!(
            "gives {service}, but the engine.* names belong to the engine. Rename the service."
        )));
    }
    if let Some(service) = private.iter().find(|service| !gives.contains(service)) {
        return Err(fail(format!(
            "private lists {service}, which the module does not give. Add it to gives, or remove it from private."
        )));
    }
    let commands = crate::manifest_commands::parse(&root, &gives, place)?;
    crate::manifest_programs::check(&root, &commands, place)?;
    let mut routes = manifest_routes::parse(&root, place, &gives, library)?;
    routes.extend(manifest_sessions::parse(&root, place, &gives, library)?);
    let provides = manifest_provides::parse(&root, place)?;
    let uses = uses::parse(table.get("uses"), place)?;
    let door = manifest_door::parse(&root, place, &gives)?;
    Ok(Manifest {
        auth: manifest_auth::auth(&root, place, &gives)?,
        ready: manifest_auth::start_service(&root, table, "ready", place, &gives)?,
        prepare: manifest_auth::start_service(&root, table, "prepare", place, &gives)?,
        door,
        paths: manifest_auth::start_service(&root, table, "paths", place, &gives)?,
        uses,
        provides,
        routes,
        commands,
        about: string("about")?.unwrap_or_default(),
        state,
        needs: list("needs")?,
        gives,
        secrets: list("secrets")?,
        entries: flag("entries", false)?,
        app_file: flag("app_file", false)?,
        caller: flag("caller", false)?,
        service: flag("service", false)?,
        of_service: list("of_service")?,
        secrets_in: list("secrets_in")?,
        private,
        library,
        name,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn reads_the_fields_and_refuses_a_missing_name() {
        let text = "[module]\nname = \"csv\"\nabout = \"Rows\"\nstate = \"ready\"\nneeds = [\"db.run/1\"]\ngives = [\"csv.read/1\"]\n";
        let manifest = parse(text, "module.toml").expect("valid");
        assert_eq!(manifest.name, "csv");
        assert_eq!(manifest.needs, ["db.run/1"]);
        assert_eq!(manifest.state, "ready");
        assert!(parse("[module]\nabout = \"x\"\n", "module.toml").is_err());
        assert!(parse("name = \"csv\"\n", "module.toml").is_err(), "the table is required");
    }

    #[test]
    fn a_module_without_a_library_gives_nothing_and_private_names_a_gift() {
        let plain = "[module]\nname = \"db\"\nabout = \"Models\"\nstate = \"trial\"\nlibrary = false\n";
        let manifest = parse(plain, "module.toml").expect("valid");
        assert!(!manifest.library);
        let gives = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\ngives = [\"db.run/1\"]\n";
        assert!(parse(gives, "module.toml").is_err(), "no library, no service");
        let caller = "[module]\nname = \"ai\"\nabout = \"x\"\nstate = \"trial\"\nlibrary = false\ncaller = true\n";
        assert!(parse(caller, "module.toml").is_err());
        let stray = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\ngives = [\"a/1\"]\nprivate = [\"b/1\"]\n";
        assert!(parse(stray, "module.toml").is_err(), "private must be given");
        let private = "[module]\nname = \"db\"\nabout = \"x\"\nstate = \"trial\"\ngives = [\"db.query/1\"]\nprivate = [\"db.query/1\"]\n";
        assert_eq!(parse(private, "module.toml").expect("valid").private, ["db.query/1"]);
    }
}
