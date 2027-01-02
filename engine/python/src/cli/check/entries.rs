//! What `check` says about who may enter: each way that the app opens to
//! everybody, once, and each read that sees past a rule of `only`.

use v2_studio_format::{Explain, Level, Problem};

use super::{Found, plain};
use crate::checking::{self, at, problem};

fn placed(mut one: Problem, place: Option<&v2_studio_format::Place>) -> Problem {
    if let Some(place) = place {
        one = at(one, place.file.clone(), place.line, place.column.max(1));
    }
    one
}

pub(super) fn of(atlas: &Explain) -> Vec<Found> {
    let mut found = Vec::new();
    // A problem that `check` has said already is not said again.
    if let Some(error) = atlas.error.as_ref().filter(|error| !error.ends_with(checking::REPORTED)) {
        let text = format!("the ways into the app could not all be read: {error}");
        let mut one = problem("explain.failed", text);
        one.level = Level::Warning;
        found.push(plain(one));
    }
    // The paths of modules are listed by `explain`: their module.toml says them,
    // not the app.
    let own = atlas.ways.iter().filter(|way| way.public && way.handler.is_some());
    for way in own {
        let handler = way.handler.as_deref().unwrap_or_default();
        let text = format!("{} ({handler}) is open to everybody: public=True", way.name);
        let mut one = placed(problem("access.public", text), way.at.as_ref());
        one.level = Level::Info;
        found.push(plain(one));
    }
    for read in &atlas.open_reads {
        let permissions = read.permissions.join(" or ");
        let text = format!(
            "{} can reach {} ({} reads the table {}), which has a rule of only, without allow= \
             {permissions}: every row of the tenant is seen there. Name the permission in allow= \
             if the rule should count",
            read.entry, read.model, read.through, read.table
        );
        let mut one = placed(problem("access.only", text), read.at.as_ref());
        one.level = Level::Warning;
        found.push(plain(one));
    }
    found
}
