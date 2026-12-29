//! The rules between features: a contract is for another feature, a class is
//! for its own, and features do not need each other in a circle.

use std::collections::HashSet;

use v2_circles::{Graph, Kind as Circle, Sure};
use v2_core::refuse;

use crate::NodeId;
use crate::graph::{Node, Result};
use crate::world::{Kind, Role, World};

/// What one handler parameter asked for.
pub(crate) struct Ask {
    pub feature: Option<u32>,
    pub node: NodeId,
    pub place: String,
}

/// One feature asks a contract of another.
struct Uses {
    from: u32,
    to: u32,
    /// `Orders.payments asks Payments`
    what: String,
}

/// `apart`: a feature uses another one only through a contract.
pub(crate) fn check<W: World>(
    world: &mut W,
    nodes: &[Node],
    joined: &[NodeId],
    asks: &[Ask],
    apart: bool,
) -> Result<()> {
    let mut walk = Walk {
        world,
        nodes,
        apart,
        uses: Vec::new(),
    };
    for &node in joined {
        let provider = &nodes[node].provider;
        let Some(feature) = provider.feature else {
            continue;
        };
        if matches!(provider.kind, Kind::Contract | Kind::List) {
            continue;
        }
        for need in &nodes[node].needs {
            let place = format!("{}.{}", provider.name, need.name);
            walk.from(feature, need.node, &place, &mut HashSet::new())?;
        }
    }
    for ask in asks {
        if let Some(feature) = ask.feature {
            walk.from(feature, ask.node, &ask.place, &mut HashSet::new())?;
        }
    }
    walk.refuse_circle()
}

struct Walk<'a, W> {
    world: &'a mut W,
    nodes: &'a [Node],
    apart: bool,
    uses: Vec<Uses>,
}

impl<W: World> Walk<'_, W> {
    /// Looks at what a class of `feature` asked for at `place`. What belongs to
    /// no feature is walked through, so it is no way around the rules.
    fn from(
        &mut self,
        feature: u32,
        node: NodeId,
        place: &str,
        seen: &mut HashSet<NodeId>,
    ) -> Result<()> {
        if !seen.insert(node) {
            return Ok(());
        }
        let nodes = self.nodes;
        let provider = &nodes[node].provider;
        if provider.kind == Kind::Contract {
            return self.contract(feature, node, place);
        }
        match provider.feature {
            // A list is only a step in between.
            _ if provider.kind == Kind::List => {}
            // Its own needs are checked from its own start.
            Some(other) if other == feature || provider.role == Role::Plain => return Ok(()),
            Some(other) => {
                return match self.apart {
                    true => self.direct(feature, other, node, place),
                    false => Ok(()),
                };
            }
            None => {}
        }
        for need in &nodes[node].needs {
            self.from(feature, need.node, place, seen)?;
        }
        Ok(())
    }

    fn contract(&mut self, feature: u32, node: NodeId, place: &str) -> Result<()> {
        let nodes = self.nodes;
        let contract = &nodes[node].provider;
        let Some(to) = contract.feature else {
            return Ok(());
        };
        if to == feature {
            let service = nodes[node].needs.first();
            let service = service.map_or("the service", |need| &nodes[need.node].provider.name);
            refuse!(
                "{place} asks for the contract {} of its own feature {}. Inside a feature ask \
                 for the class, so the call joins the transaction: write {service} there.",
                contract.name,
                self.world.feature_name(feature)
            );
        }
        self.uses.push(Uses {
            from: feature,
            to,
            what: format!("{place} asks {}", contract.name),
        });
        Ok(())
    }

    fn direct(&mut self, feature: u32, other: u32, node: NodeId, place: &str) -> Result<()> {
        let provider = &self.nodes[node].provider;
        let (own, theirs) = (
            self.world.feature_name(feature),
            self.world.feature_name(other),
        );
        let contracts = self.world.contracts_of(provider);
        let instead = match contracts.is_empty() {
            true => format!(
                "Write a @contract in the api module of {theirs}, let a service name it as a base \
                 class, and ask for that"
            ),
            false => format!("Ask for {} there", contracts.join(" or ")),
        };
        refuse!(
            "{place} is in the feature {own}, and asks for {}, a class of the feature {theirs}. A \
             feature uses another one only through its contract. {instead}, or set [shape] kind = \
             \"monolith\".",
            provider.name
        );
    }

    fn refuse_circle(self) -> Result<()> {
        let Some(last) = self.uses.iter().map(|one| one.from.max(one.to)).max() else {
            return Ok(());
        };
        let mut graph = Graph::default();
        for feature in 0..=last {
            graph.add(&self.world.feature_name(feature));
        }
        for one in &self.uses {
            graph.edge(one.from as usize, one.to as usize, Sure::Always, one.what.clone());
        }
        let found = graph.found(Circle::Features);
        let Some(first) = found.first() else {
            return Ok(());
        };
        let (path, lines) = (first.path(), first.lines());
        found.into_iter().for_each(|one| self.world.circle(one));
        refuse!(
            "the features need each other in a circle: {path}. {lines}. Send a durable event one \
             way instead of a call, or merge the features."
        );
    }
}
