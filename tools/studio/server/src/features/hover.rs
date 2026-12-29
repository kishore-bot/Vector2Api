//! What `explain` knows, on the decorators. Names come from the project, so all
//! of it is escaped for Markdown, and the editor runs no command links.

use v2_studio_format::{Contract, Explain, MethodKind, Role, Route, Unit};

use super::names::{declared, short};

const DECORATORS: [&str; 7] = [
    "@unit",
    "@service",
    "@repo",
    "@contract",
    "@query",
    "@command",
    "@db",
];
const METHODS: [&str; 7] = [
    "@get", "@post", "@put", "@patch", "@delete", "@head", "@options",
];

pub fn escape(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for found in text.chars() {
        if "\\`*_{}[]<>()#+-.!|~&".contains(found) {
            safe.push('\\');
        }
        safe.push(if found.is_control() { ' ' } else { found });
    }
    safe
}

/// How names are written: escaped for Markdown, or as they are.
type Write = fn(&str) -> String;

fn list_as(title: &str, ids: &[String], write: Write) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = ids.iter().map(|id| write(id)).collect();
    format!("\n\n{title}: {}", ids.join(", "))
}

fn list(title: &str, ids: &[String]) -> String {
    list_as(title, ids, escape)
}

fn describe(route: &Route, write: Write, bold: &str) -> String {
    let mut text = format!(
        "{bold}{}{bold} {}",
        write(&route.method),
        write(&route.path)
    );
    text.push_str(&format!("\n\nHandler: {}", write(&route.handler)));
    let access = match (&route.permission, route.public) {
        (Some(permission), _) => format!("permission {}", write(permission)),
        (None, true) => "public".to_string(),
        (None, false) => "signed in".to_string(),
    };
    text.push_str(&format!("\n\nAccess: {access}"));
    text.push_str(&list_as("Tables", &route.tables, write));
    text.push_str(&list_as("Events sent", &route.events, write));
    text.push_str(&list_as("Also", &route.notes, write));
    text
}

pub fn route(route: &Route) -> String {
    describe(route, escape, "**")
}

/// For the output panel.
pub fn plain(route: &Route) -> String {
    describe(route, crate::run::clean::line, "")
}

fn unit(explain: &Explain, unit: &Unit) -> String {
    let role = match unit.role {
        Role::Unit => "unit",
        Role::Service => "service",
        Role::Repo => "repo",
        Role::Provider => "provider",
        Role::Unknown => "class",
    };
    let users: Vec<String> = explain
        .units
        .iter()
        .filter(|other| other.uses.contains(&unit.id))
        .map(|other| other.id.clone())
        .collect();
    let mut text = format!("**{role}** {}", escape(&unit.id));
    text.push_str(&list("Uses", &unit.uses));
    text.push_str(&list("Used by", &users));
    text
}

fn contract(contract: &Contract) -> String {
    let service = contract
        .service
        .as_deref()
        .map_or("none".to_string(), escape);
    let mut text = format!(
        "**contract** {}\n\nService: {service}",
        escape(&contract.id)
    );
    text.push_str(&list("Used by", &contract.used_by));
    let methods: Vec<String> = contract.methods.iter().map(|m| m.name.clone()).collect();
    text.push_str(&list("Methods", &methods));
    text
}

/// The name declared under the decorators that start at `line`.
fn below(text: &str, line: u32) -> Option<&str> {
    text.lines().skip(line as usize).take(12).find_map(declared)
}

/// `word` is the name under the cursor, `line` counts from 0.
pub fn hover(explain: &Explain, file: &str, text: &str, line: u32, word: &str) -> Option<String> {
    if !DECORATORS.contains(&word) && !METHODS.contains(&word) {
        return None;
    }
    let name = below(text, line)?;
    let near = |at_line: u32| at_line.abs_diff(line + 1);
    if let Some(found) = explain
        .routes
        .iter()
        .filter(|r| r.at.file == file && short(&r.handler) == name)
        .min_by_key(|r| near(r.at.line))
    {
        return Some(route(found));
    }
    if let Some(found) = explain
        .contracts
        .iter()
        .find(|c| c.at.file == file && short(&c.id) == name)
    {
        return Some(contract(found));
    }
    if let Some(found) = explain
        .units
        .iter()
        .find(|u| u.at.file == file && short(&u.id) == name)
    {
        return Some(unit(explain, found));
    }
    let methods = explain
        .contracts
        .iter()
        .flat_map(|c| c.methods.iter().map(move |m| (c, m)));
    if let Some((owner, method)) = methods
        .filter(|(_, m)| m.at.file == file && m.name == name)
        .min_by_key(|(_, m)| near(m.at.line))
    {
        let kind = match method.kind {
            MethodKind::Query => "query: reads only",
            MethodKind::Command => "command: may write",
            MethodKind::Unknown => "method",
        };
        let inputs: Vec<String> = method.input.iter().map(|p| p.name.clone()).collect();
        let mut out = format!("**{kind}**\n\nContract: {}", escape(&owner.id));
        out.push_str(&list("Takes", &inputs));
        return Some(out);
    }
    let function = explain
        .functions
        .iter()
        .filter(|f| f.at.file == file && short(&f.id) == name)
        .min_by_key(|f| near(f.at.line))?;
    let writes = if function.writes {
        "writes"
    } else {
        "reads only"
    };
    let mut out = format!(
        "**database function** {}\n\nIt {writes}",
        escape(&function.id)
    );
    out.push_str(&list("Tables", &function.tables));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{escape, hover};
    use crate::features::sample;

    #[test]
    fn decorators_show_what_is_known() {
        let explain = sample::explain();
        let api = "@contract\nclass Payments(Protocol): ...\n";
        let text = hover(&explain, "features/payments/api.py", api, 0, "@contract").expect("hover");
        assert!(text.contains("PaymentService"));
        let unit = "@unit\nclass Orders:\n    @post('/orders')\n    async def place(self): ...\n";
        let text = hover(&explain, "features/orders/unit.py", unit, 2, "@post").expect("hover");
        assert!(text.contains("orders:create"));
        assert_eq!(
            hover(&explain, "features/orders/unit.py", unit, 2, "post"),
            None
        );
    }

    #[test]
    fn names_of_the_project_cannot_make_links() {
        assert_eq!(escape("[a](command:x)"), "\\[a\\]\\(command:x\\)");
    }
}
