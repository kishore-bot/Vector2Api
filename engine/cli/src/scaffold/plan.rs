//! The plan for the data: which tables each service owns, who reads them, and
//! what is left to do by hand. `split` and `join` never move data.

use super::facts::{Facts, Link};
use super::toml_text::Service;

/// `[(service, its features)]` after the change. Empty: the app is one again.
pub(super) fn text(facts: &Facts, title: &str, services: &[Service]) -> String {
    let place = |feature: &str| -> String {
        match services.iter().find(|one| one.features.iter().any(|name| name == feature)) {
            Some(service) => service.name.clone(),
            None => "the one app".into(),
        }
    };
    let mut out = format!(
        "# {title}\n\nOnly vector.toml was changed. No data was moved and no migration ran.\n\n\
         ## Services\n\n"
    );
    if services.is_empty() {
        out.push_str("One app again, `[shape] kind = \"modular\"`.\n");
    }
    for service in services {
        out.push_str(&format!("- {}: {}\n", service.name, service.features.join(", ")));
    }
    out.push_str("\n## Tables\n\n| Table | Feature | Service | Read or written by |\n| --- | --- | --- | --- |\n");
    for table in &facts.tables {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            table.name,
            or_none(&table.owner),
            place(&table.owner),
            table.used_by.join(", ")
        ));
    }
    if facts.tables.is_empty() {
        out.push_str("\nThe app has no tables: there is no data to move.\n");
    }
    links(&mut out, "Contracts that travel between services", &facts.contracts, &place);
    links(&mut out, "Events that travel between services", &facts.events, &place);
    out.push_str("\n## By hand\n\n");
    if services.is_empty() {
        out.push_str(
            "1. When the services had databases of their own: stop writes, copy the tables above \
             into one database, check the row counts, then point `[db]` at it.\n\
             2. When they shared one database, nothing has to move.\n\
             3. The module remote is still in use; `vector2 remove remote` takes it out.\n",
        );
    } else {
        out.push_str(
            "1. Install the module remote if it is not: `vector2 install remote --from FOLDER`.\n\
             2. Give each service its own database or schema, or leave them on one for now. A \
             SQLite file cannot be shared between machines.\n\
             3. To move a table: stop writes, copy it, check the row counts, point the service at \
             the new place, run `vector2 migrate` there, and only then remove the old table.\n\
             4. Give uat and release their own `url` for each service, and make certificates: \
             `vector2 secrets services --flavor release`.\n\
             5. A contract call now has a network in between: a `@command` can end with \
             `E_UNCERTAIN`.\n",
        );
    }
    out
}

fn or_none(feature: &str) -> &str {
    if feature.is_empty() { "none" } else { feature }
}

fn links(out: &mut String, title: &str, all: &[Link], place: &dyn Fn(&str) -> String) {
    let mut lines = String::new();
    for link in all {
        let givers = if link.sent_by.is_empty() {
            std::slice::from_ref(&link.owner)
        } else {
            &link.sent_by[..]
        };
        for giver in givers {
            for user in link.used_by.iter().filter(|user| place(user) != place(giver)) {
                lines.push_str(&format!(
                    "- {}: {giver} ({}) and {user} ({})\n",
                    link.name,
                    place(giver),
                    place(user)
                ));
            }
        }
    }
    if !lines.is_empty() {
        out.push_str(&format!("\n## {title}\n\n{lines}"));
    }
}
