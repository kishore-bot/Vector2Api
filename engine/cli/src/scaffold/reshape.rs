//! `vector2 split NAME` and `join NAME`: only `vector.toml` changes. What would
//! stop the split app at its start is refused here, with the line to write, and
//! the new file is parsed and compared before it is written.

use std::path::Path;

use toml::{Table, Value};
use v2_config::{Config, FLAVORS};

use super::facts::Facts;
use super::toml_text::{self as edit, Service};
use super::{Shape, diff, plan, write};
use crate::Reshape;
use crate::edit::file;

/// The new file and what it must say.
#[derive(Debug)]
pub(super) struct Change {
    pub text: String,
    /// Empty: the app is modular again.
    pub services: Vec<Service>,
}

/// Works out the change, writes `vector.toml` and the plan in `root`. Gives the
/// lines to print.
///
/// # Errors
/// The change is refused; then nothing was written.
pub fn reshape(
    root: &Path,
    asked: &Reshape,
    facts: &Facts,
    remote: bool,
) -> Result<String, String> {
    let path = root.join("vector.toml");
    if !write::is_file(&path)? {
        return Err("there is no vector.toml here. Nothing was changed".into());
    }
    let before = file::read_optional(&path)?.unwrap_or_default();
    let change = if asked.join {
        join(&before, facts, &asked.name, asked.into.as_deref())?
    } else {
        split(&before, facts, &asked.name, remote)?
    };
    verify(&before, &change)?;
    let mut shown = diff::changes(&before, &change.text);
    if !asked.join && !remote {
        shown.push_str(
            "\nThe module remote is not installed. vector2 dev and run need it: vector2 install \
             remote --from FOLDER (it also puts it into [modules] use).\n",
        );
    }
    if asked.dry_run {
        return Ok(format!("vector.toml would change like this (nothing was written):\n{shown}"));
    }
    let word = if asked.join { "join" } else { "split" };
    let title = format!("Data plan: {word} {}", asked.name);
    let text = plan::text(facts, &title, &change.services);
    let base = format!("{word}-{}", asked.name);
    let mut name = format!("plans/{base}.md");
    let mut number = 1;
    while write::is_folder(&root.join("plans"))? && write::is_file(&root.join(&name))? {
        number += 1;
        name = format!("plans/{base}-{number}.md");
    }
    write::create(root, &[(name.clone(), text)])?;
    if let Err(error) = file::write_atomic(&path, &change.text) {
        let _ = file::delete(&root.join(&name));
        return Err(error);
    }
    Ok(format!(
        "vector.toml changed:\n{shown}\nThe plan for the data is in {name}. No data was moved. \
         Run vector2 check."
    ))
}

fn known(facts: &Facts, name: &str) -> Result<(), String> {
    if facts.features.iter().any(|one| one.name == name) {
        return Ok(());
    }
    let names: Vec<&str> = facts.features.iter().map(|one| one.name.as_str()).collect();
    Err(format!(
        "the app has no feature {name}. Its features: {}. Nothing was changed",
        names.join(", ")
    ))
}

/// A flavor that says its own services would contradict the change of the base.
fn no_flavor_services(table: &Table) -> Result<(), String> {
    let Some(Value::Table(flavors)) = table.get("flavors") else {
        return Ok(());
    };
    for (flavor, sections) in flavors {
        for key in ["services", "shape"] {
            if sections.get(key).is_some() {
                return Err(edit::by_hand(&format!(
                    "[flavors.{flavor}.{key}] is there, so change the shape"
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn split(
    text: &str,
    facts: &Facts,
    name: &str,
    remote: bool,
) -> Result<Change, String> {
    known(facts, name)?;
    let table = edit::parse(text)?;
    no_flavor_services(&table)?;
    if facts.shape == Shape::Monolith.word() {
        return Err("a monolith lets features use each other inside. Set [shape] kind = \
                    \"modular\", make vector2 check pass, then split. Nothing was changed"
            .into());
    }
    let service = name.replace('_', "-");
    let mut services = edit::services(&table);
    let split_before = facts.shape == Shape::Services.word();
    let mut out = edit::set_kind(text, Shape::Services);
    let taken = services.iter().any(|one| one.name == service);
    let mut new = Vec::new();
    if split_before {
        let holder = services.iter_mut().find(|one| one.features.iter().any(|f| f == name));
        let Some(holder) = holder else {
            return Err(format!("{name} is in no service. Put it into one first. Nothing was changed"));
        };
        if holder.features.len() == 1 {
            return Err(format!("{name} already has its own service, {}. Nothing was changed", holder.name));
        }
        if taken {
            return Err(format!("[services.{service}] is there already. Nothing was changed"));
        }
        holder.features.retain(|feature| feature != name);
        out = edit::remove_item(&out, &format!("services.{}", holder.name), "features", name)?;
        new.push(Service { name: service, features: vec![name.to_owned()] });
    } else {
        if !services.is_empty() {
            return Err(edit::by_hand("[services] is there without kind = \"services\", so remove it"));
        }
        new.push(Service { name: service.clone(), features: vec![name.to_owned()] });
        let rest: Vec<String> = facts.features.iter().map(|one| one.name.clone()).filter(|f| f != name).collect();
        if !rest.is_empty() {
            let main = if service == "main" { "rest" } else { "main" };
            new.push(Service { name: main.into(), features: rest });
        }
    }
    let mut port = next_port(&table);
    for one in &new {
        out = edit::add_section(&out, &one.name, &one.features, port);
        port = port.saturating_add(1);
    }
    // A module in use that is not installed stops `check`; `install` adds it.
    if remote {
        out = edit::use_module(&out, "remote")?;
    }
    services.extend(new);
    services.sort_by(|a, b| a.name.cmp(&b.name));
    can_run(&table, facts, &services)?;
    Ok(Change { text: out, services })
}

pub(super) fn join(text: &str, facts: &Facts, name: &str, into: Option<&str>) -> Result<Change, String> {
    known(facts, name)?;
    let table = edit::parse(text)?;
    no_flavor_services(&table)?;
    if edit::kind(&table) != Some(Shape::Services.word()) {
        return Err("the app is not split: there is nothing to join. Nothing was changed".into());
    }
    let mut services = edit::services(&table);
    let Some(from) = services.iter().position(|one| one.features.iter().any(|f| f == name)) else {
        return Err(format!("{name} is in no service. Nothing was changed"));
    };
    let others: Vec<String> = services
        .iter()
        .enumerate()
        .filter(|(at, _)| *at != from)
        .map(|(_, one)| one.name.clone())
        .collect();
    let target = match (into, others.as_slice()) {
        (Some(into), _) if others.iter().any(|one| one == into) => Some(into.to_owned()),
        (Some(into), _) => {
            return Err(format!("there is no other service {into}. Nothing was changed"));
        }
        (None, []) => None,
        (None, [only]) => Some(only.clone()),
        (None, _) => {
            return Err(format!(
                "say which service gets {name}: --into NAME (one of: {}). Nothing was changed",
                others.join(", ")
            ));
        }
    };
    let source = services[from].name.clone();
    let alone = services[from].features.len() == 1;
    let left = others.len() + usize::from(!alone);
    let mut out = text.to_owned();
    // One service left, or none: the app is one again.
    if target.is_none() || left == 1 {
        for one in &services {
            out = edit::remove_section(&out, &format!("services.{}", one.name))?;
        }
        out = edit::set_kind(&out, Shape::Modular);
        return Ok(Change { text: out, services: Vec::new() });
    }
    let target = target.unwrap_or_default();
    out = edit::add_item(&out, &format!("services.{target}"), "features", name)?;
    out = if alone {
        edit::remove_section(&out, &format!("services.{source}"))?
    } else {
        edit::remove_item(&out, &format!("services.{source}"), "features", name)?
    };
    for one in &mut services {
        if one.name == target {
            one.features.push(name.to_owned());
        } else if one.name == source {
            one.features.retain(|feature| feature != name);
        }
    }
    services.retain(|one| !one.features.is_empty());
    can_run(&table, facts, &services)?;
    Ok(Change { text: out, services })
}

/// The first port above every url of the file, from 9443.
fn next_port(table: &Table) -> u16 {
    let Some(Value::Table(all)) = table.get("services") else {
        return 9443;
    };
    all.values()
        .flat_map(|one| edit::texts(one.get("url")))
        .filter_map(|url| url.trim_end_matches('/').rsplit_once(':')?.1.parse::<u16>().ok())
        .max()
        .map_or(9443, |port| port.saturating_add(1))
}

/// What would stop the split app when it starts, or silently change what it does.
fn can_run(table: &Table, facts: &Facts, services: &[Service]) -> Result<(), String> {
    let place = |feature: &str| services.iter().position(|one| one.features.iter().any(|f| f == feature));
    for feature in &facts.features {
        if place(&feature.name).is_none() {
            return Err(format!("the feature {} would be in no service. Nothing was changed", feature.name));
        }
    }
    let workers = |sections: &Value| sections.get("server")?.get("workers")?.as_integer();
    let base = table.get("server").and_then(|server| server.get("workers")?.as_integer());
    let flavors = table.get("flavors").and_then(Value::as_table);
    let mut all = flavors.into_iter().flat_map(Table::values).filter_map(workers).chain(base);
    if all.any(|count| count > 1) {
        return Err("a service runs with [server] workers = 1. Set it, and start more copies \
                    instead. Nothing was changed"
            .into());
    }
    for contract in &facts.contracts {
        for user in &contract.used_by {
            let owner = &contract.owner;
            let needs = facts.features.iter().any(|f| f.name == *user && f.needs.contains(owner));
            if user != owner && place(user) != place(owner) && !needs {
                return Err(format!(
                    "{user} asks {} of {owner} and would be in another service. Write \
                     needs=(\"{owner}\",) in its Feature(...) first. Nothing was changed",
                    contract.name
                ));
            }
        }
    }
    let forwards = table.get("events").is_some_and(|events| events.get("forward").is_some());
    for event in &facts.events {
        let crosses = event
            .sent_by
            .iter()
            .any(|sender| event.used_by.iter().any(|reader| place(sender) != place(reader)));
        if crosses && !event.durable {
            return Err(format!(
                "the event {} is sent and read in different services, and only a durable event \
                 leaves its process. Write @event(durable=True). Nothing was changed",
                event.name
            ));
        }
        if crosses && !forwards {
            return Err(format!(
                "the event {} crosses services, which needs a broker in [events] forward. Set it \
                 up first (page brokers of the docs). Nothing was changed",
                event.name
            ));
        }
    }
    Ok(())
}

/// The new file, read as the engine reads it: only the shape, the services and
/// the module lists may differ, and every flavor must load.
pub(super) fn verify(before: &str, change: &Change) -> Result<(), String> {
    let refused = || edit::by_hand("make this change");
    let old = edit::parse(before)?;
    let new = edit::parse(&change.text).map_err(|_| refused())?;
    let shape = if change.services.is_empty() { Shape::Modular } else { Shape::Services };
    let mut found = edit::services(&new);
    for one in &mut found {
        one.features.sort();
    }
    let mut wanted = change.services.clone();
    for one in &mut wanted {
        one.features.sort();
    }
    if others(&old) != others(&new) || hides_remote(&old, &new) || edit::kind(&new) != Some(shape.word()) || found != wanted {
        return Err(refused());
    }
    for flavor in FLAVORS {
        let loaded = Config::of_text(&change.text, flavor).and_then(|mut config| {
            config.shape()?;
            config.services()
        });
        if let Err(error) = loaded {
            return Err(format!("{error}. Nothing was changed"));
        }
    }
    Ok(())
}

/// Everything but the shape and the services, with `remote` taken out of the
/// module lists: the one thing that a change may add to them.
fn others(table: &Table) -> Table {
    fn strip(sections: &mut Table) {
        let Some(Value::Table(modules)) = sections.get_mut("modules") else {
            return;
        };
        if let Some(Value::Array(list)) = modules.get_mut("use") {
            list.retain(|one| one.as_str() != Some("remote"));
            if list.is_empty() {
                modules.remove("use");
            }
        }
        if modules.is_empty() {
            sections.remove("modules");
        }
    }
    let mut table = table.clone();
    table.remove("shape");
    table.remove("services");
    strip(&mut table);
    if let Some(Value::Table(flavors)) = table.get_mut("flavors") {
        for (_, sections) in flavors.iter_mut() {
            if let Value::Table(sections) = sections {
                strip(sections);
            }
        }
    }
    table
}

/// `remote` was added, but a flavor has a list of its own without it.
fn hides_remote(old: &Table, new: &Table) -> bool {
    let lists = |sections: &Table| -> Option<bool> {
        let list = sections.get("modules")?.get("use")?;
        Some(edit::texts(Some(list)).iter().any(|one| one == "remote"))
    };
    let added = lists(new) == Some(true) && lists(old) != Some(true);
    let flavors = new.get("flavors").and_then(Value::as_table);
    added && flavors.into_iter().flat_map(Table::values).filter_map(Value::as_table).any(|one| lists(one) == Some(false))
}
