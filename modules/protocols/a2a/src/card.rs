//! The agent card (specification 8 and 4.4). It holds the names and texts of what
//! is offered and how to sign in, and nothing of the inside of the app.

use serde_json::{Value, json};

use crate::catalogue::{Catalogue, Kind, Skill};
use crate::settings::Config;
use crate::wire::VERSION;

/// The most bytes of the text of one skill.
const MOST_TEXT: usize = 1024;

fn skill(skill: &Skill, several: bool) -> Value {
    let about = skill.about.trim();
    let about = if about.is_empty() { skill.name.as_str() } else { about };
    let mut text = about[..about.floor_char_boundary(MOST_TEXT)].to_owned();
    let (tag, modes) = match skill.kind {
        Kind::Agent => ("agent", "text/plain"),
        Kind::Operation => ("operation", "application/json"),
    };
    // Without this an agent cannot say which skill it means.
    if skill.kind == Kind::Operation {
        text.push_str(&format!("\nSend one data part: {{\"operation\": \"{}\", \"arguments\": {{}}}}", skill.name));
    } else if several {
        text.push_str(&format!("\nSend the question as text and one data part: {{\"operation\": \"{}\"}}", skill.name));
    }
    json!({
        "id": skill.name,
        "name": skill.name,
        "description": text,
        "tags": [tag],
        "inputModes": [modes],
        "outputModes": [modes],
    })
}

pub(crate) fn build(config: &Config, catalogue: &Catalogue) -> Vec<u8> {
    let several = catalogue.agents().count() > 1;
    let skills: Vec<Value> = catalogue.skills.iter().map(|one| skill(one, several)).collect();
    let card = json!({
        "name": config.name,
        "description": config.description,
        "supportedInterfaces": [
            {"url": config.url, "protocolBinding": "JSONRPC", "protocolVersion": VERSION},
        ],
        "version": config.version,
        "capabilities": {"streaming": true, "pushNotifications": false, "extendedAgentCard": false},
        "securitySchemes": {"bearer": {"httpAuthSecurityScheme": {"scheme": "Bearer"}}},
        "securityRequirements": [{"schemes": {"bearer": {"list": []}}}],
        "defaultInputModes": ["text/plain", "application/json"],
        "defaultOutputModes": ["text/plain", "application/json"],
        "skills": skills,
    });
    card.to_string().into_bytes()
}
