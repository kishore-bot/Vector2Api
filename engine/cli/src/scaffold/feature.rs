//! `vector2 new feature NAME`: the folder `features/NAME/`, the feature in
//! `App(...)`, and in a split app in one service. No file of another feature is
//! touched.

use std::path::Path;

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
    let testing = config.as_deref().is_some_and(toml_text::testing_in_dev);

    let mut files = Vec::new();
    if !has_folder {
        files.push(("features/__init__.py".to_owned(), String::new()));
    }
    files.extend(templates::feature_files(name));
    if testing {
        files.push(templates::test_file(name));
        if !write::is_file(&root.join("conftest.py"))? {
            files.push(("conftest.py".to_owned(), templates::CONFTEST.to_owned()));
        }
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
    if testing {
        made.left.push("run the new test with pytest".into());
    }
    Ok(made)
}

fn by_hand(name: &str, why: &str) -> String {
    format!(
        "the feature is NOT wired ({why}). Add to app.py: `from features.{name} import {name}` \
         and give {name} to App(...)"
    )
}
