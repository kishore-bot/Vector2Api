//! `replace=[...]`: a test puts its own provider in the place of a real one.

use v2_core::refuse;

use crate::NodeId;
use crate::graph::{Graph, Node, Result};
use crate::world::{Found, Kind, Provider, Role, World};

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
            !matches!(kind, Kind::Unit | Kind::List | Kind::Contract)
        };
        let mut pool: Vec<NodeId> = self.joined.iter().copied().filter(real).collect();
        pool.extend(self.scan(&modules)?);
        self.add_offered(&mut pool);
        pool.retain(|node| self.nodes[*node].answers_to(&new.label));
        self.prefer_app(&mut pool);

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
        // The one it stands for is the one in use, not the first that was found.
        let Some(first) = active.first().or(found.first()).filter(|_| active.len() < 2) else {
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
        let gives = self.nodes[*first].provider.gives;
        if lineage.contains(&gives) {
            new.gives = gives;
        }
        // What stands in for an object of a module answers to both of its names.
        let replaced = &self.nodes[*first];
        // A fake plays the part of the real one, or a test would hide a mistake.
        if new.role == Role::Plain {
            new.role = replaced.provider.role;
        }
        new.feature = replaced.provider.feature.or(new.feature);
        let also = match &replaced.also {
            Some(also) if replaced.provider.label == new.label => Some(also.clone()),
            Some(_) => Some(replaced.provider.label.clone()),
            None => None,
        };
        for node in active {
            self.joined.retain(|joined| *joined != node);
            self.offered.retain(|offered| *offered != node);
            self.excluded.insert(self.nodes[node].provider.source);
        }
        let new = self.join(Node::new(new, Found::Replaced));
        self.nodes[new].also = also;
        Ok(())
    }
}
