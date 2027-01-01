//! Translates the Python files ahead, so that no process does it at its start. Python
//! then takes the translated file without a look at its source (`unchecked-hash`).

use std::path::Path;

use super::Stage;
use crate::tools;

/// # Errors
/// Python cannot start, or it translated nothing.
pub fn make(stage: &Stage, python: &Path, library: &str) -> Result<(), String> {
    let mut command = tools::python(python);
    // One process and a fixed seed: the same input gives the same bytes. `-P`: nothing
    // is imported from the folder where this runs. The paths in the files begin at the
    // package; Python puts the real ones in when it loads them.
    command.env("PYTHONHASHSEED", "0").args(["-P", "-s", "-B", "-m", "compileall", "-q", "-j", "1"]);
    command.args(["--invalidation-mode", "unchecked-hash", "-s"]).arg(&stage.root);
    command.arg(stage.at(library)).arg(stage.at("app")).current_dir(&stage.root);
    // A file that Python cannot read, such as a template of a library, is an error
    // here and none for the app. One of the app is found by `check`.
    let said = tools::output(&mut command);
    let made = std::fs::read_dir(stage.at(&format!("{library}/__pycache__"))).is_ok_and(|mut all| all.any(|one| one.is_ok()));
    match (made, said) {
        (true, _) => Ok(()),
        (false, Err(why)) => Err(format!("the Python files could not be translated:\n{why}")),
        (false, Ok(_)) => Err("the Python files could not be translated".into()),
    }
}
