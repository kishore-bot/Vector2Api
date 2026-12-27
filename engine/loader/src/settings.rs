//! The settings of one module, as one LIST cell. Each pair is a LIST of two cells:
//! the key as text, then the value. An array is a LIST, at any depth; a table
//! inside a value is sent as its TOML text.
//! Entries of the module's kind come as one pair `entries`: a LIST of
//! `[entry name, LIST of pairs]`. Secrets are pairs too, read from the vault.
//!
//! The cells are built in an arena, so any depth is allowed and every list lives
//! as long as the call.

use toml::Value as Toml;
use typed_arena::Arena;
use v2_abi::{Cell, TooLong};

/// One value of a pair.
#[derive(Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<Value>),
    /// The entries of the module's kind, by name. `""` is the section itself.
    Entries(Vec<(String, Section)>),
}

/// The settings of one module, owned. Built from its section in `vector.toml`.
/// Never printed: it may hold a secret.
#[derive(Clone, Default, PartialEq)]
pub struct Section {
    pub(crate) entries: Vec<(String, Value)>,
}

impl Section {
    /// An empty section. A module with no section in `vector.toml` gets this.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Copies the values of a section. Arrays stay lists, sub-tables are sent as
    /// TOML text; the module checks the values.
    #[must_use]
    pub fn from_table(table: Option<&toml::Table>) -> Self {
        let entries = table
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value_of(value)))
            .collect();
        Self { entries }
    }

    /// Adds a pair, such as a secret. A key that is already there is replaced.
    pub fn set(&mut self, key: &str, value: Value) {
        match self.entries.iter_mut().find(|(name, _)| name == key) {
            Some((_, slot)) => *slot = value,
            None => self.entries.push((key.into(), value)),
        }
    }

    /// The value of a key.
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    /// Whether a pair with this key is there.
    #[must_use]
    pub fn has(&self, key: &str) -> bool {
        self.entries.iter().any(|(name, _)| name == key)
    }

    /// Puts a pair at the top, before the values of the user. Used for the pairs that
    /// the engine sets for every module (`folder`, `flavor`).
    pub fn prepend(&mut self, key: &str, value: Value) {
        self.entries.insert(0, (key.into(), value));
    }

    /// Adds one entry of a kind to the pair `entries`.
    pub fn add_entry(&mut self, name: &str, section: Section) {
        if !self.entries.iter().any(|(key, _)| key == "entries") {
            self.entries.push(("entries".into(), Value::Entries(Vec::new())));
        }
        if let Some((_, Value::Entries(list))) = self.entries.iter_mut().find(|(key, _)| key == "entries") {
            list.push((name.into(), section));
        }
    }

    /// Calls `use_cell` with the settings as one cell. The cell is valid inside
    /// the call only.
    ///
    /// # Errors
    /// A text or a count is too long for a cell.
    pub fn with<R>(&self, use_cell: impl FnOnce(&Cell<'_>) -> R) -> Result<R, TooLong> {
        let arena = Arena::new();
        let top = pairs_cell(&arena, &self.entries)?;
        Ok(use_cell(&top))
    }
}

fn value_of(value: &Toml) -> Value {
    match value {
        Toml::Boolean(flag) => Value::Bool(*flag),
        Toml::Integer(number) => Value::Int(*number),
        Toml::Float(number) => Value::Float(*number),
        Toml::String(text) => Value::Text(text.clone()),
        Toml::Array(items) => Value::List(items.iter().map(value_of).collect()),
        other => Value::Text(other.to_string()),
    }
}

/// Keeps a list alive for the call, and gives back a cell that points to it.
fn list<'a>(arena: &'a Arena<Vec<Cell<'a>>>, items: Vec<Cell<'a>>) -> Result<Cell<'a>, TooLong> {
    let slot: &'a Vec<Cell<'a>> = arena.alloc(items);
    Cell::list(slot)
}

fn pairs_cell<'a>(arena: &'a Arena<Vec<Cell<'a>>>, pairs: &'a [(String, Value)]) -> Result<Cell<'a>, TooLong> {
    let mut items = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        let pair = vec![Cell::text(key)?, value_cell(arena, value)?];
        items.push(list(arena, pair)?);
    }
    list(arena, items)
}

fn value_cell<'a>(arena: &'a Arena<Vec<Cell<'a>>>, value: &'a Value) -> Result<Cell<'a>, TooLong> {
    match value {
        Value::Bool(flag) => Ok(Cell::bool(*flag)),
        Value::Int(number) => Ok(Cell::int(*number)),
        Value::Float(number) => Ok(Cell::float(*number)),
        Value::Text(text) => Cell::text(text),
        Value::List(items) => {
            let cells = items.iter().map(|item| value_cell(arena, item)).collect::<Result<Vec<_>, _>>()?;
            list(arena, cells)
        }
        Value::Entries(entries) => {
            let mut items = Vec::with_capacity(entries.len());
            for (name, section) in entries {
                let pair = vec![Cell::text(name)?, pairs_cell(arena, &section.entries)?];
                items.push(list(arena, pair)?);
            }
            list(arena, items)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Section, Value};
    use v2_abi::Value as Shown;

    #[test]
    fn a_section_becomes_pairs_in_one_list() {
        let table: toml::Table = "size = 3\nname = \"x\"\nlist = [1, 2]\n".parse().expect("toml");
        let section = Section::from_table(Some(&table));
        let count = section
            .with(|cell| match cell.get() {
                Shown::List(rows) => rows.len(),
                _ => 0,
            })
            .expect("small");
        assert_eq!(count, 3);
    }

    #[test]
    fn an_array_is_a_list_at_any_depth_and_a_table_in_it_is_text() {
        let table: toml::Table = "a = [[\"x\"], [{ b = 1 }]]\n".parse().expect("toml");
        let section = Section::from_table(Some(&table));
        let Some(Value::List(outer)) = section.get("a") else { panic!("a list") };
        assert!(matches!(&outer[0], Value::List(one) if matches!(&one[..], [Value::Text(x)] if x == "x")));
        assert!(matches!(&outer[1], Value::List(one) if matches!(&one[..], [Value::Text(t)] if t.contains("b = 1"))));
    }

    #[test]
    fn entries_nest_two_lists_deeper_and_appear_only_when_added() {
        let mut section = Section::from_table(None);
        assert!(section.with(|cell| matches!(cell.get(), Shown::List(rows) if rows.is_empty())).expect("ok"));
        let mut logs = Section::empty();
        logs.set("password", Value::Text("secret".into()));
        section.add_entry("logs", logs);
        let shown = section
            .with(|cell| match cell.get() {
                Shown::List(rows) => rows.len(),
                _ => 0,
            })
            .expect("small");
        assert_eq!(shown, 1, "only the entries pair is added");
    }
}
