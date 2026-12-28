//! `[mcp]` names routes of the app. Checked here, so the start and `vector2 check`
//! say the same words before any agent asks.

use std::sync::Arc;

use http::Method;
use pyo3::prelude::*;
use v2_config::Config;
use v2_config::rules::line_of;
use v2_sdk::tool_route::{ToolRoute, refusal};

use super::super::make::Maker;
use crate::checking;
use crate::declare::Operation;
use crate::errors::StartupError;

/// `alone`: every route of the app is here. A service of a split app has only its
/// own, so a name that it does not know may be one of another service.
pub(super) fn check(config: &mut Config, compiled: &[(Arc<Operation>, Arc<[Maker]>)], alone: bool) -> PyResult<()> {
    let Some(section) = config.module_section("mcp") else { return Ok(()) };
    // A session is not listed to a module, so it is no route here either.
    let routes = || compiled.iter().map(|(one, _)| &**one).filter(|one| one.session.is_none());
    let mut refused = Vec::new();
    for (key, writes) in [("tools", false), ("writes", true)] {
        let named = section.get(key).and_then(|value| value.as_array());
        // A value that is no list of texts is refused by the module, with its words.
        for name in named.into_iter().flatten().filter_map(|value| value.as_str()) {
            let found = routes().find(|one| one.name == name).map(|one| ToolRoute {
                read: one.method == Method::GET || one.method.as_str() == "QUERY",
                stream: one.streams,
                public: one.public,
            });
            if found.is_none() && !alone {
                continue;
            }
            if let Some(why) = refusal(name, writes, found, routes().map(|one| one.name.as_str())) {
                refused.push((key, why));
            }
        }
    }
    if !checking::active() {
        return match refused.is_empty() {
            true => Ok(()),
            false => Err(StartupError::new_err(
                refused.into_iter().map(|(_, why)| why).collect::<Vec<_>>().join(" "),
            )),
        };
    }
    for (key, why) in refused {
        let mut one = checking::problem("mcp.route", why);
        // `vector.toml line 4`
        let place = line_of(config, "mcp", key);
        if let Some((file, line)) = place.rsplit_once(" line ")
            && let Ok(line) = line.parse()
        {
            one = checking::at(one, file.to_owned(), line, 1);
        }
        checking::report(one);
    }
    Ok(())
}
