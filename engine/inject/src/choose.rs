//! Which providers fit a want, and what to say when none does.

use v2_core::StartupError;

use crate::NodeId;
use crate::graph::{Graph, Node, Result};
use crate::world::{Found, Kind, TypeId, TypeInfo, Want, World};

impl<W: World> Graph<'_, W> {
    /// The providers that fit. More than one is for the caller to refuse.
    pub(crate) fn choose(&mut self, want: &Want, home: &str, need: &str) -> Result<Vec<NodeId>> {
        let mut fitting = Vec::new();
        for node in self.pool(want.ty, Some(home), false)? {
            if self.nodes[node].answers_to(&want.label) && self.accepts(node, want.ty, need)? {
                fitting.push(node);
            }
        }
        self.prefer_app(&mut fitting);
        let only = |found: fn(Found) -> bool| -> Vec<NodeId> {
            let nodes = fitting.iter().copied();
            nodes
                .filter(|node| found(self.nodes[*node].found))
                .collect()
        };
        let replaced = only(|found| found == Found::Replaced);
        if !replaced.is_empty() {
            return Ok(replaced);
        }
        // A listed value wins over what is only marked. A match for one flavor
        // is never dropped by a guess: two of them stay two.
        let listed = only(|found| found != Found::Automatic);
        let flavored = |node: &NodeId| self.nodes[*node].provider.flavors.is_some();
        if !listed.is_empty() && !fitting.iter().any(flavored) {
            return Ok(listed);
        }
        Ok(fitting)
    }

    /// A provider of the application wins over the object of a module.
    pub(crate) fn prefer_app(&self, fitting: &mut Vec<NodeId>) {
        let app = |node: &NodeId| self.nodes[*node].found != Found::Module;
        if fitting.iter().any(app) {
            fitting.retain(app);
        }
    }

    /// Every provider that could fit: the listed ones, then the marked ones of
    /// the modules that `home` can see, then those of the installed modules in use.
    /// Only those of this flavor, unless `every`.
    pub(crate) fn pool(
        &mut self,
        wanted: TypeId,
        home: Option<&str>,
        every: bool,
    ) -> Result<Vec<NodeId>> {
        let of_app = |node: &NodeId| {
            let node: &Node = &self.nodes[*node];
            node.found != Found::Automatic
                && !matches!(node.provider.kind, Kind::List | Kind::Contract)
        };
        let mut pool: Vec<NodeId> = self.joined.iter().copied().filter(of_app).collect();

        // The module of the asker, and the one that defines the type.
        let mut modules: Vec<String> = home.map(Into::into).into_iter().collect();
        // A ready unit of the framework uses what the application marks.
        if home.is_none_or(|home| home.starts_with("vector2.")) {
            modules.extend(self.unit_modules.iter().cloned());
        }
        modules.push(self.world.type_info(wanted).module);
        pool.extend(self.scan(&modules)?);
        self.add_offered(&mut pool);
        if !every {
            pool.retain(|node| self.nodes[*node].used_in(&self.flavor));
        }
        Ok(pool)
    }

    /// Adds the objects of modules that are not in `pool` yet: one that was asked
    /// for before has joined the application.
    pub(crate) fn add_offered(&self, pool: &mut Vec<NodeId>) {
        for node in &self.offered {
            if !pool.contains(node) {
                pool.push(*node);
            }
        }
    }

    /// The marked providers of these modules. One that is imported in a second
    /// module is still one.
    pub(crate) fn scan(&mut self, modules: &[String]) -> Result<Vec<NodeId>> {
        let mut found = Vec::new();
        for module in modules {
            if !self.modules.contains_key(module) {
                let mut marked = Vec::new();
                for provider in self.world.marked(module)? {
                    let source = provider.source;
                    let node = *self.by_source.entry(source).or_insert_with(|| {
                        self.nodes.push(Node::new(provider, Found::Automatic));
                        self.nodes.len() - 1
                    });
                    marked.push(node);
                }
                self.modules.insert(module.clone(), marked);
            }
            for node in &self.modules[module] {
                let source = self.nodes[*node].provider.source;
                if !self.excluded.contains(&source) && !found.contains(node) {
                    found.push(*node);
                }
            }
        }
        Ok(found)
    }

    /// Whether it gives `wanted`, or a type below it. A protocol takes only its
    /// exact type, so nothing fits by accident.
    pub(crate) fn accepts(&mut self, node: NodeId, wanted: TypeId, need: &str) -> Result<bool> {
        let gives = self.nodes[node].provider.gives;
        if gives == wanted {
            return Ok(true);
        }
        if self.world.type_info(wanted).protocol {
            return Ok(false);
        }
        self.world.is_a(gives, wanted).map_err(|why| {
            StartupError::new(format!(
                "{need}, but it cannot be compared with the providers ({why}). Use a normal base \
                 class."
            ))
        })
    }

    /// Why nothing fits, and how to change that.
    pub(crate) fn missing(
        &mut self,
        want: &Want,
        info: &TypeInfo,
        home: &str,
        need: &str,
    ) -> Result<StartupError> {
        let name = &info.name;
        if info.protocol {
            return Ok(StartupError::new(format!(
                "{need}, but no provider says it gives {name}. Add gives={name} to its @provider, \
                 or return it from a provider function. A protocol matches only its exact type. \
                 Use a normal base class if subclasses should match."
            )));
        }
        let mut names = Vec::new();
        let mut flavors = Vec::new();
        for node in self.pool(want.ty, Some(home), true)? {
            if !self.accepts(node, want.ty, need)? {
                continue;
            }
            let node = &self.nodes[node];
            if !node.used_in(&self.flavor) {
                if node.answers_to(&want.label) {
                    flavors.extend(node.provider.flavors.iter().flatten().cloned());
                }
            } else if let Some(label) = &node.provider.label {
                names.push(label.clone());
            }
        }
        let list = |mut all: Vec<String>| {
            all.sort_unstable();
            all.dedup();
            match all.is_empty() {
                true => "none".into(),
                false => all.join(", "),
            }
        };
        // Why a module gives none, asked only when no name of this type exists.
        let hint = (flavors.is_empty() && names.is_empty()).then(|| self.world.hint(want.ty)).flatten();
        let text = if let Some(hint) = hint {
            format!("{need}, but {hint}")
        } else if !flavors.is_empty() {
            format!(
                "{need}, but there is no provider in the flavor '{0}'. Providers exist for: {1}. \
                 Add one for '{0}' with flavor= on @provider, @service or @repo.",
                self.flavor,
                list(flavors)
            )
        } else if want.label.is_some() {
            format!(
                "{need}, but nothing provides it with that name. Names of {name}: {}.",
                list(names)
            )
        } else if !names.is_empty() {
            format!(
                "{need}, but nothing provides an unnamed {name}. Names here: {}. Ask with \
                 Annotated[{name}, Named(...)].",
                list(names)
            )
        } else if let Some(unseen) = self.world.unseen(want.ty) {
            format!(
                "{need}, but nothing it can see provides it. {unseen} does: import it in {home}, \
                 or put it in {}, next to {name}.",
                info.module
            )
        } else {
            format!(
                "{need}, but nothing provides it. Mark it with @service, @repo or @provider, \
                 or pass provide=[...]."
            )
        };
        Ok(StartupError::new(text))
    }
}
