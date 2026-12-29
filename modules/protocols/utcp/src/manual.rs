//! Interpret only literal, approved, same-origin JSON POST templates.

use serde_json::Value;
use v2_sdk::Val;

use crate::config::{Config, MAX_TOOLS};

pub(crate) struct Tool {
    pub(crate) name: String,
    description: String,
    input_schema: String,
}

impl Tool {
    pub(crate) fn cell(self) -> Val {
        Val::list([Val::from(self.name), Val::from(self.description), Val::from(self.input_schema)])
    }
}

pub(crate) fn tools(config: &Config, bytes: &[u8]) -> Option<Vec<Tool>> {
    let manual: Value = serde_json::from_slice(bytes).ok()?;
    if manual["manual_version"] != "1.0.0" || manual["utcp_version"] != "1.1.0" {
        return None;
    }
    let tools = manual["tools"].as_array()?;
    if tools.len() > MAX_TOOLS {
        return None;
    }
    let mut approved: Vec<Tool> = Vec::new();
    for entry in tools {
        let Some(name) = entry["name"].as_str() else { continue };
        let Some(path) = config.tools.get(name) else { continue };
        if approved.iter().any(|tool| tool.name == name) {
            return None;
        }
        let target = &entry["tool_call_template"];
        if target["call_template_type"] != "http" || target["http_method"] != "POST"
            || target["url"] != format!("{}{}", config.origin, path) || target["body_field"] != "body"
        {
            continue;
        }
        let inputs = &entry["inputs"];
        let Some(properties) = inputs["properties"].as_object() else { continue };
        if inputs["type"] != "object" || inputs["required"] != serde_json::json!(["body"])
            || properties.len() != 1 || !inputs["properties"]["body"].is_object()
        {
            continue;
        }
        approved.push(Tool {
            name: name.to_owned(),
            description: entry["description"].as_str().unwrap_or_default().chars().take(500).collect(),
            input_schema: inputs["properties"]["body"].to_string(),
        });
    }
    Some(approved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manual(url: &str, method: &str) -> Vec<u8> {
        json!({
            "utcp_version":"1.1.0", "manual_version":"1.0.0",
            "tools":[{
                "name":"read", "description":"example",
                "inputs":{"type":"object","properties":{"body":{"type":"object"}},"required":["body"]},
                "tool_call_template":{"call_template_type":"http","url":url,"http_method":method,"body_field":"body"}
            }]
        }).to_string().into_bytes()
    }

    #[test]
    fn a_manual_can_only_describe_a_preconfigured_literal_post() {
        let mut config = Config { origin: "https://example.test".into(), ..Config::default() };
        config.tools.insert("read".into(), "/read".into());
        for (url, method) in [
            ("https://different.example/read", "POST"),
            ("https://example.test/different", "POST"),
            ("https://example.test/read?extra", "POST"),
            ("https://example.test/read", "GET"),
        ] {
            assert!(tools(&config, &manual(url, method)).unwrap().is_empty());
        }
        assert_eq!(tools(&config, &manual("https://example.test/read", "POST")).unwrap()[0].name, "read");
    }
}
