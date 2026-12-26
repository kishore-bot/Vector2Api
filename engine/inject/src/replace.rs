//! `replace=[...]`: a test puts its own provider in the place of a real one.

use v2_core::refuse;

use crate::NodeId;
use crate::graph::{Graph, Node, Result};
use crate::world::{Found, Kind, Provider, World};

impl<W: World> Graph<'_, W> {
    /// Takes the place of the one provider with its type, or that it extends,
    /// or that extends it. Labels must be equal. Anything else is an error, so
    /// a typo is never silent. The replaced one is never opened.
    pub(crate) fn replace(&mut self, mut new: Provider) -> Result<()> {
        let lineage = self.world.ancestors(new.gives);
        self.excluded.insert(new.source);

        let mut modules = self.unit_modules.clone();
        for ty in &lineage {
            modules.push(self.world.type_info(*ty).module);
        }
        modules.push(new.module.clone());
        let real = |node: &NodeId| {
            let kind = self.nodes[*node].provider.kind;
            !matches!(kind, Kind::Unit | Kind::List)
        };
        let mut pool: Vec<NodeId> = self.joined.iter().copied().filter(real).collect();
        pool.extend(self.scan(&modules)?);
        pool.retain(|node| self.nodes[*node].provider.label == new.label);

        let gives = |node: &NodeId| self.nodes[*node].provider.gives;
        let mut found = pool.clone();
        found.retain(|node| gives(node) == new.gives);
        if found.is_empty() {
            found.clone_from(&pool);
            found.retain(|node| lineage.contains(&gives(node)));
        }
        if found.is_empty() {
            for node in pool {
                let above = self.world.ancestors(self.nodes[node].provider.gives);
                if above.contains(&new.gives) {
                    found.push(node);
                }
            }
        }
        let mut active = found.clone();
        active.retain(|node| self.nodes[*node].used_in(&self.flavor));
        // Providers of other flavors only: none is used now, so none has to go.
        let Some(first) = found.first().filter(|_| active.len() < 2) else {
            let titles: Vec<_> = active
                .iter()
                .map(|node| self.nodes[*node].title())
                .collect();
            let which = match titles.is_empty() {
                true => String::new(),
                false => format!(": {}", titles.join(", ")),
            };
            let label = new.label.map(|label| format!(" named '{label}'"));
            refuse!(
                "replace={} matches {} providers of {}{}{which}. It must match exactly one. \
                 Extend the class it replaces, or say what it gives with @provider(gives=...).",
                new.name,
                active.len(),
                self.world.type_info(new.gives).name,
                label.unwrap_or_default()
            );
        };
        let first = self.nodes[*first].provider.gives;
        if lineage.contains(&first) {
            new.gives = first;
        }
        for node in active {
            self.joined.retain(|joined| *joined != node);
            self.excluded.insert(self.nodes[node].provider.source);
        }
        self.join(Node::new(new, Found::Replaced));
        Ok(())
    }
}
