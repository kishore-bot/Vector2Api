//! `vector2 list` and `vector2 info NAME`: what is installed, what can be
//! installed, and what is not built yet.

use super::env::{Env, installed_names};
use crate::catalog::{self, Module, State};

pub fn list(env: &Env) -> Result<(), String> {
    let in_use = env.in_use()?;
    let installed = installed_names(env);
    println!("installed:");
    print_rows(&installed, |m| format!("  {:<14} {:<8} {}", m.id(), m.state.word(), m.about));
    let available: Vec<&Module> = catalog::MODULES
        .iter()
        .filter(|m| m.name.is_some() && m.state != State::Planned && !installed.iter().any(|i| i.id() == m.id()))
        .collect();
    println!("available (vector2 install NAME):");
    print_rows(&available, |m| format!("  {:<14} {:<8} {}", m.id(), m.state.word(), m.about));
    let planned: Vec<&Module> = catalog::MODULES
        .iter()
        .filter(|m| m.name.is_some() && m.state == State::Planned)
        .collect();
    println!("not built yet:");
    print_rows(&planned, |m| format!("  {:<14} {:<8} {}", m.id(), m.state.word(), m.about));
    if !in_use.is_empty() {
        println!("in vector.toml: {}", in_use.join(", "));
    }
    Ok(())
}

fn print_rows(rows: &[&Module], line: impl Fn(&Module) -> String) {
    if rows.is_empty() {
        println!("  (none)");
    }
    for row in rows {
        println!("{}", line(row));
    }
}

pub fn info(env: &Env, name: &str) -> Result<(), String> {
    let module = catalog::any(name).ok_or_else(|| format!("unknown module {name}. Run: vector2 list"))?;
    let in_use = env.in_use()?;
    let listed = |items: &[&str]| if items.is_empty() { "none".to_string() } else { items.join(", ") };
    println!("name: {}", module.id());
    println!("about: {}", module.about);
    println!("state: {}", module.state.word());
    println!("needs: {}", listed(module.needs));
    println!("gives: {}", listed(module.gives));
    println!("folder: modules/{}", module.folder);
    if let Some(install) = module.name {
        println!("installed: {}", if env.installed(install) { "yes" } else { "no" });
        println!("in vector.toml: {}", if in_use.iter().any(|u| u == install) { "yes" } else { "no" });
    }
    Ok(())
}
