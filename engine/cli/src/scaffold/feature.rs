//! `vector2 new feature NAME`: the folder `features/NAME/`, the feature in
//! `App(...)`, and in a split app in one service. No file of another feature is
//! touched.

use std::path::Path;

use super::fields::{self, Field};
use super::full::{self, Plan};
use super::look::{self, Has};
use super::names::{Taken, check_feature};
use super::new::Made;
use super::{templates, toml_text, write};
use crate::NewFeature;
use crate::edit::file;

/// What the Python side reads from `app.py`.
pub struct AppSource<'a> {
    pub file: &'a Path,
    /// The new text with the feature in `App(...)`, parsed once. `Err`: why it
    /// cannot be changed.
    pub wired: Result<(String, String), String>,
    pub callers: Callers,
}

/// Who can call the routes of the made feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callers {
    /// A module in use says who calls.
    Module,
    /// `app.py` got this token for dev.
    Token(String),
    /// `app.py` has `tokens=` already.
    Tokens,
}

/// Makes the feature in the app folder `root`.
///
/// # Errors
/// The name or a file is refused (then nothing was written), or a write failed.
pub fn new_feature(
    root: &Path,
    asked: &NewFeature,
    taken: &Taken,
    app: &AppSource<'_>,
) -> Result<Made, String> {
    let name = asked.name.as_str();
    check_feature(name, taken)?;
    let mut fields = fields::parse(&asked.fields, &taken.keywords)?;
    if fields.is_empty() {
        fields.push(Field::title());
    }
    if !write::is_file(app.file)? {
        return Err(format!(
            "there is no {}. Run it in the folder of the app, or give --app FILE",
            app.file.display()
        ));
    }
    let folder = root.join("features");
    let has_folder = write::is_folder(&folder)?;
    if write::is_folder(&folder.join(name))? || write::is_file(&folder.join(format!("{name}.py")))? {
        return Err(format!("features/{name} is already there. Nothing was changed"));
    }
    let config_path = root.join("vector.toml");
    let config = if write::is_file(&config_path)? {
        file::read_optional(&config_path)?
    } else {
        None
    };
    // Worked out before the first write, so a refusal leaves nothing behind.
    let with_service = toml_text::add_to_service(
        config.as_deref(),
        name,
        asked.service.as_deref(),
    )?;
    let has = look::look(root, config.as_deref());

    let mut files = Vec::new();
    if !has_folder {
        files.push(("features/__init__.py".to_owned(), String::new()));
    }
    files.extend(match asked.small {
        true => small_files(name, &has),
        false => feature_files(name, &fields, &has),
    });
    if has.testing && !write::is_file(&root.join("conftest.py"))? {
        files.push(("conftest.py".to_owned(), templates::CONFTEST.to_owned()));
    }
    let mut made = Made {
        files: write::create(root, &files)?,
        ..Made::default()
    };
    let service_line = "vector.toml: add the feature to the features of one [services.NAME]";
    let open = |made: &Made, error: String, left: &str| {
        format!("{error}. Written: {}. Left to do: {left}", made.files.join(", "))
    };
    let both = match with_service {
        Some(_) => format!("add the feature to App(...) in app.py, and {service_line}"),
        None => "add the feature to App(...) in app.py".to_owned(),
    };
    let wired = match &app.wired {
        // Somebody may have saved the file since it was parsed.
        Ok((before, after)) => match file::read_optional(app.file) {
            Ok(Some(now)) if now == *before => {
                file::write_atomic(app.file, after).map_err(|error| open(&made, error, &both))?;
                made.files.push("app.py (changed)".into());
                true
            }
            _ => {
                made.left.push(by_hand(name, "app.py changed while the command ran"));
                false
            }
        },
        Err(why) => {
            made.left.push(by_hand(name, why));
            false
        }
    };
    if let Some(text) = with_service {
        // A service that lists a feature the app does not have stops the start.
        if wired {
            file::write_atomic(&config_path, &text)
                .map_err(|error| open(&made, error, service_line))?;
            made.files.push("vector.toml (changed)".into());
        } else {
            made.left.push(format!("then {service_line}"));
        }
    }
    // The small one has one route, open to everybody: nothing to tell.
    if !asked.small {
        made.left.extend(notes(name, &has, &app.callers, wired));
    }
    if has.testing {
        made.left.push("run the new test with pytest".into());
    }
    Ok(made)
}

/// `unit.py`, `service.py` and a test of the one route.
fn small_files(name: &str, has: &Has) -> Vec<(String, String)> {
    let mut files = templates::feature_files(name);
    if has.testing {
        files.push(templates::test_file(name));
    }
    files
}

/// The files with their texts. Without `testing` no test is written.
fn feature_files(name: &str, fields: &[Field], has: &Has) -> Vec<(String, String)> {
    let plan = Plan {
        name,
        fields,
        database: has.database,
        tenants: has.database && has.tenants,
    };
    let mut files = full::files(&plan);
    if !has.testing {
        files.retain(|(path, _)| !path.ends_with(&format!("/test_{name}.py")));
    }
    files
}

/// What the developer must know about who may call, and the database.
fn notes(name: &str, has: &Has, callers: &Callers, wired: bool) -> Vec<String> {
    let permissions = format!("\"{name}:read\", \"{name}:write\"");
    let mut out = vec![match callers {
        Callers::Module => format!("give the permissions {permissions} to those who may use it"),
        Callers::Token(token) if wired => format!(
            "app.py now has a token for dev only: send `Authorization: Bearer {token}`. Before \
             uat or release add a login module (vector2 install login) and remove tokens="
        ),
        Callers::Token(_) => format!(
            "the routes need a caller: add tokens= (dev only) with {permissions}, or a login module"
        ),
        Callers::Tokens => format!("add {permissions} to a token of tokens= in app.py"),
    }];
    if !has.database {
        out.push(format!(
            "no database module is in use, so the rows are kept in memory. For a table: vector2 \
             install sqlite --from FOLDER, add [db] with kind = \"sqlite\" and name = \"app.db\", \
             then delete features/{name} and its two places in app.py and make it again"
        ));
    } else if has.tenants {
        out.push("the table has tenant=True, as other tables of the app do".into());
    }
    if has.testing && has.unmarked {
        out.push(
            "the tests take only a database with `test` in its name, and empty it: \
             [flavors.dev.db] name = \"app_test.db\""
                .into(),
        );
    }
    out
}

fn by_hand(name: &str, why: &str) -> String {
    format!(
        "the feature is NOT wired ({why}). Add to app.py: `from features.{name} import {name}` \
         and give {name} to App(...)"
    )
}
