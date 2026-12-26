//! What a reviewer should do before a step that is hard on a running app: the two
//! releases that replace it, and a backup for a step that deletes values.

use crate::step::{Breaks, Risk, Step};

/// Zero, one or two lines for one step.
pub(crate) fn notes(step: &Step) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(breaks) = &step.breaks {
        out.push(two_releases(breaks));
    }
    if step.risk == Risk::Destructive {
        out.push("take a backup first".into());
    }
    out
}

fn two_releases(breaks: &Breaks) -> String {
    let (first, then) = match breaks {
        Breaks::DropTable(table) => (
            format!("release the app that no longer uses {table}"),
            "drop the table".to_owned(),
        ),
        Breaks::DropColumn { table, column } => (
            format!("release the app that no longer uses {table}.{column}"),
            "drop the column".to_owned(),
        ),
        Breaks::RenameTable { old, new } => (
            format!("add {new}, let the app write both and copy the old rows"),
            format!("release the app that reads only {new}, then drop {old}"),
        ),
        Breaks::RenameColumn { table, old, new } => (
            format!("add {table}.{new}, let the app write both and copy the old values"),
            format!("release the app that reads only {new}, then drop {old}"),
        ),
        Breaks::Required { table, column } => (
            format!("release with {table}.{column} nullable, let the app fill it and fill the old rows"),
            "make it required".to_owned(),
        ),
        Breaks::NewType { table, column } => (
            format!("add a new column of the new type next to {table}.{column}, write both and copy"),
            "release the app that reads only the new column, then drop the old one".to_owned(),
        ),
    };
    format!("the old version of the app breaks. Two releases: 1) {first}; 2) {then}")
}
