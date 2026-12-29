//! Which tables a plan reads and which it writes, from its compiled programs.
//! Rules of `only`, links, inner rows and counts are all statements or filters
//! there. No `match` here has a wildcard arm: a new kind of statement does not
//! compile until somebody has said what it reads and writes.

use std::sync::Arc;

use crate::cache::{Cache, Set};
use crate::fixed_text;
use crate::model::{Catalog, ModelId, OnDelete};
use crate::sweep_once::ONCE_TABLE;
use crate::op::{Filter, Op, Owned};
use crate::program::Program;
use crate::rules::words;

/// The numbers of one plan, over all its variants.
#[derive(Default)]
pub(crate) struct PlanTables {
    /// What a kept answer watches.
    pub reads: Set,
    /// What a run moves.
    pub writes: Set,
    /// A table with a tenant is among them.
    pub tenant: bool,
    /// Fixed SQL of a module: nobody knows which tables it touches.
    pub fixed: bool,
}

#[derive(Default)]
struct Found {
    reads: Vec<ModelId>,
    changed: Vec<ModelId>,
    removed: Vec<ModelId>,
    /// The words of fixed SQL: each may be a table that it changes.
    words: Vec<String>,
    fixed: bool,
}

fn once<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn filter(found: &mut Found, at: &Filter) {
    match at {
        Filter::InRows { model, filter: inner, .. } => {
            once(&mut found.reads, *model);
            filter(found, inner);
        }
        Filter::All(items) | Filter::Any(items) => items.iter().for_each(|item| filter(found, item)),
        Filter::Not(inner) => filter(found, inner),
        Filter::Compare { .. }
        | Filter::Same { .. }
        | Filter::Null { .. }
        | Filter::Clock { .. }
        | Filter::In { .. }
        | Filter::Contains { .. }
        | Filter::StartsWith { .. }
        | Filter::Search { .. } => {}
    }
}

fn owned(found: &mut Found, items: &[Owned]) {
    for item in items {
        once(&mut found.reads, item.model);
        filter(found, &item.filter);
    }
}

fn statement(found: &mut Found, op: &Op) {
    match op {
        // A search of a module must not empty the cache; what may write, does.
        Op::Fixed { sql, .. } if fixed_text::only_reads(sql) => found.fixed = true,
        Op::Fixed { sql, .. } => {
            found.fixed = true;
            for word in words(sql) {
                once(&mut found.words, word.to_lowercase());
            }
        }
        Op::Select { model, filter: rows, .. }
        | Op::Lock { model, filter: rows }
        | Op::Group { model, filter: rows, .. }
        | Op::Page { model, filter: rows, .. } => {
            once(&mut found.reads, *model);
            filter(found, rows);
        }
        Op::Counts { model, filter: rows, marks } => {
            once(&mut found.reads, *model);
            filter(found, rows);
            marks.iter().for_each(|mark| filter(found, mark));
        }
        Op::Insert { model, owned: links, .. } | Op::InsertMany { model, owned: links, .. } => {
            once(&mut found.changed, *model);
            owned(found, links);
        }
        Op::Update { model, filter: rows, owned: links, .. }
        | Op::UpdateMany { model, filter: rows, owned: links, .. } => {
            once(&mut found.changed, *model);
            filter(found, rows);
            owned(found, links);
        }
        Op::Delete { model, filter: rows } => {
            once(&mut found.changed, *model);
            once(&mut found.removed, *model);
            filter(found, rows);
        }
        Op::Take { model, filter: rows, .. } => {
            once(&mut found.changed, *model);
            filter(found, rows);
        }
        Op::Upsert { model, find, guard, owned: links, .. } => {
            once(&mut found.changed, *model);
            filter(found, find);
            filter(found, guard);
            owned(found, links);
        }
    }
}

/// The models whose removed rows change rows of `model`: what it links to with
/// cascade or set_null, and on from there through cascade alone, because only a
/// cascade removes rows again (the walk of `restrict.rs`, upwards).
fn ancestors(catalog: &Catalog, model: ModelId) -> Vec<ModelId> {
    let parents = |child: ModelId, cascade_only: bool| {
        let fields = catalog.models.get(usize::from(child.0)).map(|model| model.fields.as_slice());
        fields.unwrap_or_default().iter().filter_map(move |field| {
            let reference = field.refers?;
            let counts = match reference.on_delete {
                OnDelete::Cascade => true,
                OnDelete::SetNull => !cascade_only,
                OnDelete::Restrict => false,
            };
            counts.then_some(reference.model)
        })
    };
    let mut found = Vec::new();
    parents(model, false).for_each(|parent| once(&mut found, parent));
    let mut next = 0;
    while let Some(current) = found.get(next).copied() {
        next += 1;
        parents(current, true).for_each(|parent| once(&mut found, parent));
    }
    found
}

/// The names that a table is watched and moved by: itself, and its words, which
/// is all that fixed SQL can name.
fn names(catalog: &Catalog, model: ModelId) -> Vec<String> {
    let Some(model) = catalog.models.get(usize::from(model.0)) else { return Vec::new() };
    let mut found = vec![model.table.to_lowercase()];
    for word in words(&model.table) {
        once(&mut found, word.to_lowercase());
    }
    found
}

impl Cache {
    pub(crate) fn tables_of<'p>(&self, catalog: &Catalog, programs: impl Iterator<Item = &'p Program>) -> PlanTables {
        let mut found = Found::default();
        for program in programs {
            program.ops.iter().for_each(|op| statement(&mut found, op));
        }
        let mut reads = vec![self.all()];
        for model in &found.reads {
            reads.extend(names(catalog, *model).iter().map(|name| self.changed(name)));
            for parent in ancestors(catalog, *model) {
                reads.extend(names(catalog, parent).iter().map(|name| self.removed(name)));
            }
        }
        let mut writes = Vec::new();
        for model in &found.changed {
            writes.extend(names(catalog, *model).iter().map(|name| self.changed(name)));
        }
        for model in &found.removed {
            writes.extend(names(catalog, *model).iter().map(|name| self.removed(name)));
        }
        for word in &found.words {
            writes.push(self.changed(word));
            writes.push(self.removed(word));
        }
        // Each number once: a run moves each of them.
        writes.sort_unstable_by_key(Arc::as_ptr);
        writes.dedup_by(|a, b| Arc::ptr_eq(a, b));
        // The keys of `once` are kept for the engine, which removes the old ones of
        // every tenant.
        let of_tenant = |id: &ModelId| {
            let model = catalog.models.get(usize::from(id.0));
            model.is_some_and(|model| model.tenant.is_some() && &*model.table != ONCE_TABLE)
        };
        let tenant = [&found.reads, &found.changed, &found.removed].into_iter().flatten().any(of_tenant);
        PlanTables { reads: reads.into(), writes: writes.into(), tenant, fixed: found.fixed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::DEFAULT_BYTES;
    use crate::program::Reply;

    #[test]
    fn a_search_of_a_module_moves_no_table() {
        let mut found = Found::default();
        let fixed = |sql: &str| Op::Fixed { sql: sql.into(), params: Vec::new(), columns: 1, writes: false };
        statement(&mut found, &fixed("SELECT ST_Distance(a, b) FROM parks"));
        assert!(found.words.is_empty());
        // Nobody knows what this function does.
        statement(&mut found, &fixed("SELECT tidy(a) FROM parks"));
        assert!(found.words.iter().any(|word| word == "parks"));
    }

    #[test]
    fn fixed_sql_moves_every_table_that_it_names_and_what_those_cascade_to() {
        let cache = Cache::new(DEFAULT_BYTES, std::time::Duration::from_secs(1));
        let sql = "DELETE FROM public.\"Projects\" USING tasks".into();
        let program = Program {
            name: "fixed".into(),
            ops: vec![Op::Fixed { sql, params: Vec::new(), columns: 0, writes: true }],
            trips: Vec::new(),
            slots: 0,
            writes: true,
            tenant: false,
            single: false,
            cursors: Vec::new(),
            reply: Reply::Nothing,
        };
        let tables = cache.tables_of(&Catalog::default(), std::iter::once(&program));
        for wanted in [cache.changed("projects"), cache.removed("projects"), cache.changed("tasks")] {
            assert!(tables.writes.iter().any(|table| Arc::ptr_eq(table, &wanted)));
        }
    }
}
