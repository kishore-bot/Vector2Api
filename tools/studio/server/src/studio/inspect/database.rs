//! The part "Database": the tables of the app and the newest rows of one, as
//! `vector2 db rows` gives them. Every rule is in that command; this only shows.

use serde::Deserialize;

use crate::studio::html::Html;

#[derive(Debug, Clone, Deserialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub nullable: bool,
    pub key: bool,
    pub hidden: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Table {
    pub name: String,
    pub tenant: Option<String>,
    pub personal: bool,
    pub columns: Vec<Column>,
    pub indexes: Vec<Vec<String>>,
    pub unique: Vec<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Page {
    pub table: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub next: Option<String>,
    /// Why there are no rows: `tenant`, `personal` or `key`.
    pub note: Option<String>,
}

/// What the page shows.
pub struct Shown<'a> {
    pub tables: Option<&'a [Table]>,
    /// The chosen table.
    pub open: Option<&'a str>,
    pub rows: Option<&'a Page>,
    pub tenant: Option<&'a str>,
    pub personal: bool,
    /// The rows are not the first ones.
    pub further: bool,
    pub trouble: Option<&'a str>,
    pub reading: bool,
}

pub fn panel(html: &mut Html) {
    html.raw("<main tabindex=\"-1\" aria-label=\"Database\"><section id=\"inspectdb\" tabindex=\"-1\" ");
    html.raw("aria-label=\"Tables and rows\"></section></main>");
}

fn button(html: &mut Html, what: &str, value: &str, words: &str, pressed: Option<bool>) {
    html.raw("<button type=\"button\" class=\"quiet\" data-act=\"inspect_db\"").attr("data-do", what);
    html.attr("data-value", value).attr("data-key", &format!("db-{what}-{value}"));
    if let Some(pressed) = pressed {
        html.attr("aria-pressed", if pressed { "true" } else { "false" });
    }
    html.raw(">").text(words).raw("</button>");
}

fn note(html: &mut Html, class: &'static str, words: &str) {
    html.raw("<p").attr("class", class).raw(" aria-live=\"polite\">").text(words).raw("</p>");
}

pub fn view(shown: &Shown) -> Html {
    let mut html = Html::new();
    html.raw("<div class=\"row\">");
    button(&mut html, "refresh", "", "Refresh", None);
    html.raw("</div>");
    if let Some(trouble) = shown.trouble {
        note(&mut html, "notice", trouble);
    }
    if shown.reading {
        note(&mut html, "hint", "Reading the database.");
    }
    let Some(tables) = shown.tables else {
        return html;
    };
    if tables.is_empty() {
        note(&mut html, "hint", "The app has no table that an @db function uses.");
        return html;
    }
    html.raw("<div class=\"row\">");
    for table in tables {
        button(&mut html, "open", &table.name, &table.name, Some(shown.open == Some(&table.name)));
    }
    html.raw("</div>");
    let Some(table) = tables.iter().find(|table| shown.open == Some(&table.name)) else {
        note(&mut html, "hint", "Choose a table.");
        return html;
    };
    columns(&mut html, table);
    if let Some(tenant) = &table.tenant {
        html.raw("<form class=\"row\" data-post=\"inspect_db\" data-do=\"tenant\"><label>Tenant (");
        html.text(tenant).raw(") <input name=\"value\" data-key=\"db-tenant\"");
        html.attr("value", shown.tenant.unwrap_or_default());
        html.raw("></label><button type=\"submit\" class=\"quiet\">Show its rows</button></form>");
    }
    if table.tenant.is_some() && shown.tenant.is_none() {
        note(&mut html, "hint", "Choose a tenant to see rows.");
    }
    if let Some(page) = shown.rows.filter(|page| page.table == table.name) {
        rows(&mut html, shown, table, page);
    }
    html
}

fn columns(html: &mut Html, table: &Table) {
    html.raw("<table class=\"parts\"><tr><th scope=\"col\">Column</th><th scope=\"col\">Type</th>");
    html.raw("<th scope=\"col\">Note</th></tr>");
    for column in &table.columns {
        let mut notes = Vec::new();
        if column.key {
            notes.push("key".to_owned());
        }
        if column.nullable {
            notes.push("may be empty".to_owned());
        }
        if let Some(why) = &column.hidden {
            notes.push(format!("hidden: {why}"));
        }
        html.raw("<tr><th scope=\"row\">").text(&column.name).raw("</th><td>").text(&column.kind);
        html.raw("</td><td>").text(&notes.join(", ")).raw("</td></tr>");
    }
    html.raw("</table>");
    for (word, all) in [("Unique", &table.unique), ("Index", &table.indexes)] {
        for names in all {
            note(html, "hint", &format!("{word}: {}", names.join(", ")));
        }
    }
}

fn rows(html: &mut Html, shown: &Shown, table: &Table, page: &Page) {
    if table.personal && page.note.as_deref() != Some("tenant") {
        html.raw("<div class=\"row\">");
        button(html, "personal", "", "Show personal data", Some(shown.personal));
        html.raw("</div>");
    }
    match page.note.as_deref() {
        // Said above.
        Some("tenant") => return,
        Some("personal") => return note(html, "hint", "This table has personal data. Its values are not shown yet."),
        Some("key") => return note(html, "hint", "The key of this table is secret, so no rows are shown."),
        _ => {}
    }
    if page.rows.is_empty() {
        note(html, "hint", "No rows.");
    } else {
        html.raw("<table class=\"parts\"><tr>");
        for name in &page.columns {
            html.raw("<th scope=\"col\">").text(name).raw("</th>");
        }
        html.raw("</tr>");
        for row in &page.rows {
            html.raw("<tr>");
            for cell in row {
                match cell {
                    Some(value) => html.raw("<td>").text(value).raw("</td>"),
                    None => html.raw("<td><em>empty</em></td>"),
                };
            }
            html.raw("</tr>");
        }
        html.raw("</table>");
    }
    html.raw("<div class=\"row\">");
    if shown.further {
        button(html, "first", "", "Newest rows", None);
    }
    if page.next.is_some() {
        button(html, "next", "", "Next 50", None);
    }
    html.raw("</div>");
}

#[cfg(test)]
mod tests {
    use super::{Column, Page, Shown, Table, view};

    #[test]
    fn values_and_names_stay_text() {
        let column = Column { name: "<i>".into(), kind: "text".into(), nullable: false, key: false, hidden: None };
        let table = Table {
            name: "a".into(),
            tenant: None,
            personal: false,
            columns: vec![column],
            indexes: Vec::new(),
            unique: Vec::new(),
        };
        let page = Page {
            table: "a".into(),
            columns: vec!["<i>".into()],
            rows: vec![vec![Some("<script>x</script>".into())]],
            ..Page::default()
        };
        let tables = [table];
        let shown = Shown {
            tables: Some(&tables),
            open: Some("a"),
            rows: Some(&page),
            tenant: None,
            personal: false,
            further: false,
            trouble: None,
            reading: false,
        };
        let text = view(&shown).finish();
        assert!(text.contains("&lt;script&gt;") && !text.contains("<script>") && !text.contains("<i>"), "{text}");
    }
}
