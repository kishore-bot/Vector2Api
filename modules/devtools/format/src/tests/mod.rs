//! Everything here runs the real pipeline: ruff, the gate and the comparison.

mod io;
mod meaning;
mod said;
mod traps;

use std::path::Path;

use crate::gate::Gate;
use crate::pipeline::{self, Done};
use crate::project::Project;
use crate::ruff::Style;

/// Formats `source` as the file `path` of a project that also has `others`.
fn formatted(path: &str, source: &str, others: &[(&str, &str)]) -> Result<Done, String> {
    let mut project = Project::known();
    for (name, text) in others {
        project.add(name, (*text).to_owned());
    }
    project.add(path, source.to_owned());
    pipeline::format(Path::new("."), Gate { path, project: &project }, Style::default(), source)
}

/// The new text of a file of a feature, which nothing else looks at.
fn alone(source: &str) -> String {
    match formatted("features/shop/unit.py", source, &[]) {
        Ok(done) => done.text().to_owned(),
        Err(why) => panic!("refused: {why}"),
    }
}

/// The text stays as it is, byte for byte.
fn stays(path: &str, source: &str, others: &[(&str, &str)]) {
    match formatted(path, source, others) {
        Ok(done) => assert_eq!(done.text(), source),
        Err(why) => panic!("refused: {why}"),
    }
}
