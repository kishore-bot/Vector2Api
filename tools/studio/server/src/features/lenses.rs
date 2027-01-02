//! Call, Debug, Explain and Copy as curl above each route; the service and the users
//! above each contract.

use serde_json::{Value, json};
use v2_studio_format::{Explain, Place};

use super::goto::{place_of, users};
use super::names::{line_of, route_id, short};

fn lens(line: u32, title: &str, command: &str, argument: Value) -> Value {
    json!({
        "range": {"start": {"line": line, "character": 0}, "end": {"line": line, "character": 0}},
        "command": {"title": title, "command": command, "arguments": [argument]},
    })
}

fn go(line: u32, title: &str, at: &Place) -> Value {
    lens(
        line,
        title,
        "vector2.goto",
        json!({"file": at.file, "line": at.line}),
    )
}

/// `file` is relative to the project, `text` is what the editor shows.
pub fn lenses(explain: &Explain, file: &str, text: &str, can_call: bool, can_debug: bool) -> Vec<Value> {
    let mut all = Vec::new();
    for route in explain.routes.iter().filter(|route| route.at.file == file) {
        let Some(line) = line_of(text, short(&route.handler), &route.at) else {
            continue;
        };
        let id = json!(route_id(route));
        if can_call {
            all.push(lens(line, "Call", "vector2.call", id.clone()));
        }
        if can_call && can_debug {
            all.push(lens(line, "Debug", "vector2.debug", id.clone()));
        }
        all.push(lens(line, "Explain", "vector2.explain", id.clone()));
        all.push(lens(line, "Copy as curl", "vector2.curl", id));
    }
    for contract in explain.contracts.iter().filter(|c| c.at.file == file) {
        let Some(line) = line_of(text, short(&contract.id), &contract.at) else {
            continue;
        };
        if let Some(at) = contract
            .service
            .as_deref()
            .and_then(|id| place_of(explain, id))
        {
            let name = contract.service.as_deref().map_or("", short);
            all.push(go(line, &format!("Service: {name}"), at));
        }
        for user in users(explain, contract) {
            all.push(go(line, &format!("Used by {}", short(&user.0)), user.1));
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::lenses;
    use crate::features::sample;

    #[test]
    fn lenses_stand_on_the_declaration_as_it_is_now() {
        let explain = sample::explain();
        // Two lines were added above since `vector2` looked.
        let text = "import x\n\n\n\n@unit\nclass Orders:\n    @post('/orders')\n    async def place(self): ...\n";
        let found = lenses(&explain, "features/orders/unit.py", text, true, false);
        assert_eq!(found.len(), 3);
        let debugged = lenses(&explain, "features/orders/unit.py", text, true, true);
        assert_eq!((debugged.len(), &debugged[1]["command"]["command"]), (4, &serde_json::json!("vector2.debug")));
        assert_eq!(found[0]["range"]["start"]["line"], 7);
        assert_eq!(found[0]["command"]["arguments"][0], "POST /orders");
        assert!(lenses(&explain, "features/orders/unit.py", "x = 1\n", true, true).is_empty());
        assert_eq!(
            lenses(&explain, "features/orders/unit.py", text, false, true).len(),
            2
        );
    }

    #[test]
    fn a_contract_shows_its_service_and_users() {
        let explain = sample::explain();
        let text = "@contract\nclass Payments(Protocol): ...\n";
        let found = lenses(&explain, "features/payments/api.py", text, true, true);
        assert_eq!(found[0]["command"]["title"], "Service: PaymentService");
        assert_eq!(found[1]["command"]["title"], "Used by OrderService");
    }
}
