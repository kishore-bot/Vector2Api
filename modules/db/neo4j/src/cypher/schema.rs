//! What `db create` makes: the rule of the counters, the unique rules, the
//! indexes and the search indexes, with the names that 1.0.0 gave them.

use v2_db::model::{Catalog, FieldId, Kind, Model};
use v2_db::names::constraint;

use crate::cypher::names::{self, COUNTERS, quote, sort_of, words_of};
use crate::cypher::stmt::field_at;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    Unique,
    Index,
    Search,
}

/// One unique rule or index that the models need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub kind: RuleKind,
    pub name: String,
    pub label: String,
    /// The properties, in their order.
    pub properties: Vec<String>,
}

impl Rule {
    /// The statement that makes it. It does nothing when it is there already.
    #[must_use]
    pub fn statement(&self) -> String {
        let (name, label) = (quote(&self.name), quote(&self.label));
        let list: Vec<String> = self.properties.iter().map(|p| format!("n.{}", quote(p))).collect();
        let list = list.join(", ");
        match self.kind {
            RuleKind::Unique => format!(
                "CREATE CONSTRAINT {name} IF NOT EXISTS FOR (n:{label}) REQUIRE ({list}) IS UNIQUE"
            ),
            RuleKind::Index => format!("CREATE INDEX {name} IF NOT EXISTS FOR (n:{label}) ON ({list})"),
            RuleKind::Search => {
                format!("CREATE FULLTEXT INDEX {name} IF NOT EXISTS FOR (n:{label}) ON EACH [{list}]")
            }
        }
    }
}

/// Every rule of the catalog, unique rules first. An index on the properties of a
/// unique rule is left out: the rule has its own.
///
/// # Errors
/// A name is not plain, or a rule names a field that is not there.
pub fn wanted(catalog: &Catalog) -> Result<Vec<Rule>, String> {
    names::check(catalog)?;
    let mut out = vec![Rule {
        kind: RuleKind::Unique,
        name: format!("{COUNTERS}_name"),
        label: COUNTERS.to_owned(),
        properties: vec!["name".to_owned()],
    }];
    for model in &catalog.models {
        of_model(model, &mut out)?;
    }
    Ok(out)
}

fn of_model(model: &Model, out: &mut Vec<Rule>) -> Result<(), String> {
    let name_of = |id: FieldId| field_at(model, id).map(|field| field.name.to_string());
    let tenant = model.tenant.map(name_of).transpose()?;
    let mut uniques: Vec<Vec<String>> = vec![vec![name_of(model.key)?]];
    for rule in &model.unique {
        let mut columns = rule.fields.iter().map(|id| name_of(*id)).collect::<Result<Vec<_>, _>>()?;
        if let Some(tenant) = tenant.as_ref().filter(|_| !rule.across_tenants) {
            columns.retain(|column| column != tenant);
            columns.insert(0, tenant.clone());
        }
        if !uniques.contains(&columns) {
            uniques.push(columns);
        }
    }
    let rule = |kind, columns: &[String], word, properties| {
        let borrowed: Vec<&str> = columns.iter().map(String::as_str).collect();
        Rule {
            kind,
            name: constraint(&model.table, &borrowed, word),
            label: model.table.to_string(),
            properties,
        }
    };
    for columns in &uniques {
        out.push(rule(RuleKind::Unique, columns, "unique", columns.clone()));
    }

    // The declared indexes, then one for each link and one for the tenant.
    let mut indexes: Vec<Vec<FieldId>> = model.index.clone();
    for (place, field) in model.fields.iter().enumerate() {
        let id = FieldId(u16::try_from(place).map_err(|_| "a model has too many fields")?);
        let first = indexes.iter().any(|columns| columns.first() == Some(&id));
        if (field.refers.is_some() || model.tenant == Some(id)) && !first {
            indexes.push(vec![id]);
        }
    }
    for ids in indexes {
        let columns = ids.iter().map(|id| name_of(*id)).collect::<Result<Vec<_>, _>>()?;
        if columns.is_empty() || uniques.contains(&columns) {
            continue;
        }
        // A decimal is compared and ordered by its sort key, so that is indexed.
        let properties = ids
            .iter()
            .map(|id| {
                field_at(model, *id).map(|field| match field.kind {
                    Kind::Decimal => sort_of(&field.name),
                    _ => field.name.to_string(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let made = rule(RuleKind::Index, &columns, "index", properties);
        if !out.contains(&made) {
            out.push(made);
        }
    }
    for field in model.fields.iter().filter(|field| field.searchable) {
        if field.kind != Kind::Text {
            return Err(format!("{}: {} is searchable, so it must be a text field", model.name, field.name));
        }
        let columns = [field.name.to_string()];
        out.push(rule(RuleKind::Search, &columns, "search", vec![words_of(&field.name)]));
    }
    Ok(())
}
