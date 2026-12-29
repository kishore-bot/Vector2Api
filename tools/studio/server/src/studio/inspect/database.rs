//! The part "Database": the tables of the app and the newest rows of one, as
//! `vector2 db rows` gives them. Every rule is in that command; this only shows.

use serde::Deserialize;

use crate::studio::html::Html;
use crate::studio::pieces::{empty, waiting};

const ICON: &str = "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><rect x=\"3.5\" y=\"4.5\" width=\"17\" height=\"15\" rx=\"3.5\"></rect><path d=\"M3.5 10h17M9.5 10v9.5\"></path></svg>";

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

fn button(html: &mut Html, what: &str, value: &str, words: &'static str, pressed: Option<bool>) {
    html.raw("<button type=\"button\" class=\"quiet\" data-act=\"inspect_db\"").attr("data-do", what);
    html.attr("data-value", value).attr("data-key", &format!("db-{what}-{value}"));
    if let Some(pressed) = pressed {
        html.attr("aria-pressed", if pressed { "true" } else { "false" });
    }
    html.raw(">").raw(words).raw("</button>");
}

fn note(html: &mut Html, class: &'static str, words: &str) {
    html.raw("<p").attr("class", class).raw(" aria-live=\"polite\">").text(words).raw("</p>");
}

/// The tables on the left, the chosen one on the right.
pub fn view(shown: &Shown) -> Html {
    let mut html = Html::new();
    let tables = shown.tables.unwrap_or_default();
    html.raw("<nav class=\"tables\" aria-label=\"Tables\"><div class=\"row\"><h3>Tables</h3>");
    button(&mut html, "refresh", "", "Refresh", None);
    html.raw("</div><ul>");
    for table in tables {
        html.raw("<li><button type=\"button\" class=\"route\" data-act=\"inspect_db\" data-do=\"open\"");
        html.attr("data-value", &table.name).attr("data-key", &format!("db-open-{}", table.name));
        if shown.open == Some(&*table.name) {
            html.raw(" aria-current=\"true\"");
        }
        html.raw(">").raw(ICON).raw("<span><b>").text(&table.name).raw("</b><span class=\"hint\">");
        html.number(table.columns.len() as u64).raw(if table.columns.len() == 1 { " column" } else { " columns" });
        if table.tenant.is_some() {
            html.raw(", by tenant");
        }
        if table.personal {
            html.raw(", personal");
        }
        html.raw("</span></span></button></li>");
    }
    html.raw("</ul></nav><div class=\"sheet\">");
    if let Some(trouble) = shown.trouble {
        note(&mut html, "notice", trouble);
    }
    match tables.iter().find(|table| shown.open == Some(&*table.name)) {
        Some(table) => sheet(&mut html, shown, table),
        None if shown.reading => waiting(&mut html, "Reading the database"),
        None if shown.tables.is_none() => {}
        None if tables.is_empty() => empty(&mut html, "The app has no table that an @db function uses."),
        None => empty(&mut html, "Choose a table to see its rows."),
    }
    html.raw("</div>");
    html
}

/// One table: its name, what can be done with it, and its rows.
fn sheet(html: &mut Html, shown: &Shown, table: &Table) {
    let page = shown.rows.filter(|page| page.table == table.name);
    let filled = page.is_some_and(|page| !page.rows.is_empty());
    html.raw("<div class=\"row head\"><h2>").text(&table.name).raw("</h2>");
    if let Some(tenant) = &table.tenant {
        html.raw("<form class=\"row\" data-post=\"inspect_db\" data-do=\"tenant\"><label>Tenant <span class=\"hint\">");
        html.text(tenant).raw("</span> <input name=\"value\" data-key=\"db-tenant\"");
        html.attr("value", shown.tenant.unwrap_or_default());
        html.raw("></label><button type=\"submit\" class=\"quiet\">Show its rows</button></form>");
    }
    if table.personal && page.is_some_and(|page| page.note.as_deref() != Some("tenant")) {
        button(html, "personal", "", "Show personal data", Some(shown.personal));
    }
    if filled {
        html.raw("<input type=\"search\" class=\"find\" data-find=\"1\" aria-label=\"Find in the rows shown\"");
        html.raw(" placeholder=\"Find in these rows\">");
    }
    html.raw("</div>");
    for (word, all) in [("Unique", &table.unique), ("Index", &table.indexes)] {
        for names in all {
            note(html, "hint", &format!("{word}: {}", names.join(", ")));
        }
    }
    let why = match page.and_then(|page| page.note.as_deref()) {
        _ if shown.reading => None,
        _ if table.tenant.is_some() && shown.tenant.is_none() => Some("Type a tenant above to see its rows."),
        Some("personal") => Some("This table has personal data. Its values are not shown yet."),
        Some("key") => Some("The key of this table is secret, so no rows are shown."),
        _ if page.is_some() && !filled => Some("No rows."),
        _ => None,
    };
    if let Some(page) = page.filter(|_| filled) {
        grid(html, table, page);
    } else {
        columns(html, table);
        if shown.reading {
            waiting(html, "Reading the rows");
        }
        if let Some(why) = why {
            empty(html, why);
        }
    }
    let next = page.is_some_and(|page| page.next.is_some());
    if filled || shown.further {
        html.raw("<div class=\"row foot\"><span class=\"hint\" id=\"dbcount\">");
        html.number(page.map_or(0, |page| page.rows.len()) as u64);
        html.raw(if shown.further { " older rows" } else { " rows, the newest first" }).raw("</span>");
        if shown.further {
            button(html, "first", "", "Newest rows", None);
        }
        if next {
            button(html, "next", "", "Next 50", None);
        }
        html.raw("</div>");
    }
}

/// The type of a column, and what else is known of it.
fn kind(html: &mut Html, column: &Column) {
    html.raw("<small>");
    if column.key {
        html.raw("key, ");
    }
    html.text(&column.kind);
    if column.nullable {
        html.raw(", may be empty");
    }
    if let Some(why) = &column.hidden {
        html.raw(", hidden: ").text(why);
    }
    html.raw("</small>");
}

/// The columns alone, while there are no rows to stand under them.
fn columns(html: &mut Html, table: &Table) {
    html.raw("<ul class=\"columns\" aria-label=\"Columns\">");
    for column in &table.columns {
        html.raw("<li><b>").text(&column.name).raw("</b>");
        kind(html, column);
        html.raw("</li>");
    }
    html.raw("</ul>");
}

/// The rows. The page sorts and searches them; a chosen row opens beside them.
fn grid(html: &mut Html, table: &Table, page: &Page) {
    let known = |name: &String| table.columns.iter().find(|column| column.name == *name);
    let numbers: Vec<bool> = page
        .columns
        .iter()
        .map(|name| known(name).is_some_and(|column| matches!(&*column.kind, "int" | "float" | "decimal")))
        .collect();
    html.raw("<div class=\"beside\"><div class=\"scroll\"><table class=\"grid\"><thead><tr>");
    for (name, number) in page.columns.iter().zip(&numbers) {
        html.raw(if *number { "<th scope=\"col\" class=\"number\">" } else { "<th scope=\"col\">" });
        html.raw("<button type=\"button\" data-sort=\"1\"><b>").text(name).raw("</b>");
        if let Some(column) = known(name) {
            kind(html, column);
        }
        html.raw("</button></th>");
    }
    html.raw("</tr></thead><tbody>");
    for row in &page.rows {
        html.raw("<tr tabindex=\"0\" data-row=\"1\">");
        for (at, cell) in row.iter().enumerate() {
            html.raw(if numbers.get(at) == Some(&true) { "<td class=\"number\">" } else { "<td>" });
            match cell {
                Some(value) => html.text(value),
                None => html.raw("<em>empty</em>"),
            };
            html.raw("</td>");
        }
        html.raw("</tr>");
    }
    html.raw("</tbody></table></div><aside class=\"record\" aria-label=\"The chosen row\" aria-live=\"polite\" hidden></aside></div>");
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
