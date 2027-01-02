//! The other ways into the app: what the marks of modules open (`@webhook`,
//! `@on_message`, ...), the web paths of the modules, the brokers, and the other
//! services of a split app. Also the work, for what it reads.

use pyo3::prelude::*;
use v2_config::Shape;
use v2_loader::Owned;
use v2_studio_format::{Explain, Place, Way};

use super::Made;
use super::events;
use super::nodes::{Graph, feature_name, id, place};
use super::routes::open_reads;
use super::walk::{Root, Walk};
use crate::declare::{WorkArg, WorkInfo};

/// Marks whose methods only the app itself runs: nobody outside starts them.
const OWN: [&str; 3] = ["jobs", "userdata", "agents"];

/// The modules whose routes and calls reach routes of the app.
const REACHING: [&str; 5] = ["mcp", "a2a", "graphql", "grpc", "jsonrpc"];

fn option<'a>(info: &'a WorkInfo, key: &str) -> Option<&'a str> {
    info.options.iter().find_map(|(name, value)| match value {
        Owned::Text(text) if name == key => Some(text.as_str()),
        _ => None,
    })
}

/// The way that a marked method is, when it is one.
fn marked(info: &WorkInfo, handler: &str, at: &Place) -> Option<Way> {
    let way = |kind: &str, name: String, public: bool, sender: Option<String>, who: String| Way {
        kind: kind.into(),
        name,
        handler: Some(handler.to_owned()),
        public,
        permission: option(info, "allow").map(str::to_owned),
        sender,
        who,
        at: Some(at.clone()),
    };
    match info.module.as_str() {
        "webhooks" => {
            let sender = option(info, "sender").unwrap_or_default().to_owned();
            let who = format!("calls that {sender} signed; the module checks the signature");
            let name = format!("POST {}", option(info, "path").unwrap_or_default());
            Some(way("webhook", name, false, Some(sender), who))
        }
        "mqtt" => {
            let topic = option(info, "topic").unwrap_or_default().to_owned();
            Some(match option(info, "sender").filter(|sender| !sender.is_empty()) {
                Some(sender) => {
                    let who = format!("messages that {sender} signed");
                    way("message", topic, false, Some(sender.to_owned()), who)
                }
                None => {
                    let who = "everybody who may publish on the broker (public=True)".into();
                    way("message", topic, true, None, who)
                }
            })
        }
        // A listener gets what the app sends; a broker is listed by itself.
        "events" => None,
        module if OWN.contains(&module) => None,
        module => {
            let who = match option(info, "allow") {
                Some(permission) => format!("as the module {module} says, with the permission {permission}"),
                None => format!("as the module {module} says"),
            };
            Some(way(module, handler.to_owned(), false, None, who))
        }
    }
}

/// Every marked method: what it reads, and the way that it opens.
fn works<'py>(
    made: &Made<'_, '_, 'py>,
    graph: &mut Graph<'py>,
    walk: &mut Walk<'_, '_, '_, 'py>,
    explain: &mut Explain,
) -> PyResult<()> {
    for runnable in made.works {
        let method = &runnable.method;
        let request = graph.request(made, &method.needs.steps);
        let Some(this) = graph.behind(method.this, request) else {
            continue;
        };
        let node = &graph.nodes[this];
        let Some(class) = node.class.clone() else {
            continue;
        };
        let handler = id(node.feature.as_deref(), &method.info.name);
        let function = class.getattr(method.function.as_str()).ok();
        let at = function.and_then(|one| place(made, &one)).or_else(|| place(made, &class));
        let at = at.unwrap_or_default();
        let py = made.world.tools.py;
        let given = method.args.iter().filter_map(|one| match &one.from {
            WorkArg::Injected(from) => Some((one.name.bind(py).to_string_lossy().into_owned(), graph.behind(*from, request)?)),
            _ => None,
        });
        let root = Root { node: this, method: method.function.clone(), given: given.collect() };
        for one in &method.args {
            if let WorkArg::Injected(from) = &one.from {
                graph.parameter(*from, request, &handler);
            }
        }
        let reached = walk.follow(graph, vec![root])?;
        open_reads(&handler, option(&method.info, "allow"), &at, &reached, explain);
        for event in &reached.events {
            events::uses(explain, event, &handler, true);
        }
        if let ("events", Some(event)) = (method.info.module.as_str(), option(&method.info, "event")) {
            events::listener(explain, event, &handler, &at);
        }
        explain.ways.extend(marked(&method.info, &handler, &at));
    }
    Ok(())
}

/// The web paths of the modules, as their module.toml gives them.
fn paths(made: &Made<'_, '_, '_>, explain: &mut Explain) {
    let Some(plan) = made.modules else {
        return;
    };
    for route in plan.web_routes() {
        let permission = route.session.as_ref().and_then(|session| session.allow.clone());
        let mut who = match (&permission, route.public) {
            (Some(permission), _) => format!("a caller with the permission {permission}"),
            // Such as /mcp and /auth/me: the engine lets the request in.
            (None, true) => "the engine lets everybody in; the module decides".into(),
            (None, false) => "a signed-in caller".into(),
        };
        if let Some(seconds) = route.fresh {
            who.push_str(&format!(", with a login of the last {seconds} seconds"));
        }
        if REACHING.contains(&route.module.as_str()) {
            who.push_str(". A call of a route keeps the rule of that route");
        }
        if let Some(rate) = &route.rate {
            who.push_str(&format!(" (rate: {} in {} s)", rate.requests, rate.seconds));
        }
        explain.ways.push(Way {
            kind: "path".into(),
            name: format!("{} {} of the module {}", route.method, route.path, route.module),
            public: route.public,
            permission,
            who,
            ..Way::default()
        });
    }
    for (module, _, _) in plan.path_services() {
        let mut who = "the module makes these paths when the app starts, so they are not listed here".to_owned();
        if REACHING.contains(&module) {
            who.push_str(". A call of a route keeps the rule of that route");
        }
        explain.ways.push(Way {
            kind: "path".into(),
            name: format!("paths of the module {module}"),
            who,
            ..Way::default()
        });
    }
}

pub(super) fn ways<'py>(
    made: &Made<'_, '_, 'py>,
    graph: &mut Graph<'py>,
    walk: &mut Walk<'_, '_, '_, 'py>,
    explain: &mut Explain,
) -> PyResult<()> {
    works(made, graph, walk, explain)?;
    paths(made, explain);
    for module in &made.receivers {
        explain.ways.push(Way {
            kind: "broker".into(),
            name: format!("events that {module} receives"),
            who: "everybody who may publish on the broker; the listeners run for them".into(),
            ..Way::default()
        });
    }
    if made.shape == Shape::Services && made.modules.is_some_and(|plan| plan.uses("remote")) {
        for given in made.world.contracts.values() {
            let feature = feature_name(made, given.giver.feature);
            explain.ways.push(Way {
                kind: "remote".into(),
                name: id(feature.as_deref(), &given.spec.name),
                who: "the other services of the app, each with its certificate".into(),
                ..Way::default()
            });
        }
    }
    explain.ways.sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
    Ok(())
}
