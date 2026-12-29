//! What a document costs, and how many routes it runs. Both are counted before
//! the first route, and every alias counts.

use super::Node;
use crate::lang::Refusal;
use crate::settings::Config;

/// What one route costs on top of its field.
const ROUTE: u64 = 10;

/// `page` is a page size that a field above gave and no list has used yet.
fn of<'a>(nodes: impl Iterator<Item = &'a Node>, page: Option<u64>, config: &Config) -> u64 {
    nodes.filter(|node| node.live).fold(0_u64, |sum, node| {
        let page = node.page.or(page);
        let (times, below) = match node.ty.has_list() {
            true => (page.unwrap_or(config.list_cost).max(1), None),
            false => (1, page),
        };
        let own = 1 + if node.operation.is_some() { ROUTE } else { 0 };
        let children = of(node.children.iter(), below, config).saturating_mul(times);
        sum.saturating_add(own).saturating_add(children)
    })
}

pub(super) fn check(roots: &[Node], config: &Config) -> Result<(), Refusal> {
    let calls = roots.iter().filter(|node| node.live && node.operation.is_some()).count();
    if calls > config.max_calls {
        return Err(Refusal::TooLarge(format!("the document runs more than {} routes", config.max_calls)));
    }
    // Introspection runs no route, and the size of its answer has its own limit.
    let data = roots.iter().filter(|node| !node.name.starts_with("__"));
    let cost = of(data, None, config);
    match cost > config.max_cost {
        true => Err(Refusal::TooLarge(format!("the document costs {cost}, more than {}", config.max_cost))),
        false => Ok(()),
    }
}
