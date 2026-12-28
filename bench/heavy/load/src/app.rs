//! What the client knows of the made app: its features (`manifest.json`) and the rule
//! that every row follows, so an answer can be checked without a copy of the database.

use serde_json::Value;

use crate::wire::Result;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    Relation,
    Tool,
}

#[derive(Debug)]
pub struct Feature {
    pub name: String,
    pub kind: Kind,
    /// The fifth route of a plain feature: stats, find or export.
    pub variant: String,
}

#[derive(Debug)]
pub struct Manifest {
    pub features: Vec<Feature>,
    pub tenants: usize,
    pub password: String,
}

impl Manifest {
    pub fn read(path: &str) -> Result<Self> {
        let all: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let features = all["features"]
            .as_array()
            .ok_or("the manifest has no features")?
            .iter()
            .map(|one| Feature {
                name: text(&one["name"]),
                kind: match one["kind"].as_str() {
                    Some("relation") => Kind::Relation,
                    Some("tool") => Kind::Tool,
                    _ => Kind::Plain,
                },
                variant: text(&one["variant"]),
            })
            .collect();
        let tenants = all["tenants"].as_u64().ok_or("the manifest has no tenants")? as usize;
        Ok(Self { features, tenants, password: text(&all["password"]) })
    }

    pub fn of(&self, kind: Kind) -> Vec<usize> {
        (0..self.features.len()).filter(|&at| self.features[at].kind == kind).collect()
    }
}

/// The amount of the row `n` of a tenant. `drive.py` seeds with the same rule.
pub fn amount(tenant: usize, n: u64) -> u64 {
    (tenant as u64 * 1_000_003 + n * 7919) % 100_000
}

pub fn title(tenant: usize, letter: char, n: u64) -> String {
    format!("t{tenant}/{letter}{n}")
}

pub fn bucket(tenant: usize, n: u64) -> String {
    format!("t{tenant}/b{}", n % 5)
}

/// The number in a title of this tenant: `t3/w17` gives 17.
pub fn number(tenant: usize, title: &str) -> Option<u64> {
    let rest = title.strip_prefix(&format!("t{tenant}/"))?;
    rest.strip_prefix(['s', 'w'])?.parse().ok()
}

/// A row that a tenant may see: its own title, the amount of that title and, when the
/// row has one, the bucket of that title.
pub fn row(tenant: usize, value: &Value) -> std::result::Result<(), String> {
    let title = value["title"].as_str().ok_or("a row has no title")?;
    let n = number(tenant, title).ok_or_else(|| format!("tenant t{tenant} got the row {title}"))?;
    if value["amount"].as_u64() != Some(amount(tenant, n)) {
        return Err(format!("the amount of {title} is {}", value["amount"]));
    }
    match value["bucket"].as_str() {
        Some(found) if found != bucket(tenant, n) => Err(format!("the bucket of {title} is {found}")),
        _ => Ok(()),
    }
}
