//! Messages of the editor.

use serde_json::{Value, json};
use v2_studio_format::Place;

use super::{Pending, Server};
use crate::features;
use crate::features::suggestions::Known;
use crate::lsp::documents::{self, Documents};
use crate::lsp::message::{self, Incoming, METHOD_NOT_FOUND};
use crate::lsp::uri;
use crate::project::files::inside;

const COMMANDS: [&str; 14] = [
    "vector2.run",
    "vector2.debug",
    "vector2.stop",
    "vector2.restart",
    "vector2.check",
    "vector2.refresh",
    "vector2.explain",
    "vector2.curl",
    "vector2.call",
    "vector2.goto",
    "vector2.format",
    "vector2.suggestion.show",
    "vector2.suggestion.fix",
    "vector2.suggestion.ignore",
];

fn text_of<'a>(value: &'a Value, path: &str) -> &'a str {
    value
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn number_of(value: &Value, path: &str) -> u32 {
    let found = value.pointer(path).and_then(Value::as_u64);
    found.and_then(|n| u32::try_from(n).ok()).unwrap_or(0)
}

impl Server {
    pub(super) fn client(&mut self, incoming: Incoming) -> bool {
        let Incoming {
            id,
            method,
            params,
            result,
        } = incoming;
        match (method, id) {
            (Some(method), Some(id)) if method == "textDocument/formatting" => {
                self.format_document(id, &params);
            }
            (Some(method), Some(id)) => {
                let answer = match self.request(&method, &params) {
                    Some(value) => message::result(id, value),
                    None => message::error(id, METHOD_NOT_FOUND, "not supported"),
                };
                self.send(&answer);
            }
            (Some(method), None) => return self.notification(&method, &params),
            (None, Some(id)) => self.reply(id.as_u64(), &result),
            (None, None) => {}
        }
        true
    }

    /// The developer answered a question.
    fn reply(&mut self, id: Option<u64>, result: &Value) {
        let Some(pending) = id.and_then(|id| self.pending.remove(&id)) else {
            return;
        };
        let pending = match pending {
            Pending::Reason(key) => return self.typed(&key, result),
            Pending::Applied => return self.applied(result),
            other => other,
        };
        if text_of(result, "/title") != super::messages::GO_ON {
            if matches!(pending, Pending::Call(..)) {
                self.not_sent();
            }
            return;
        }
        match pending {
            Pending::Serve => self.start_app(),
            Pending::Call(spec, token, route) => self.send_call(spec, token, route),
            Pending::Reason(_) | Pending::Applied => {}
        }
    }

    fn request(&mut self, method: &str, params: &Value) -> Option<Value> {
        Some(match method {
            "initialize" => self.initialize(params),
            "shutdown" => Value::Null,
            "textDocument/codeLens" => json!(self.lenses(text_of(params, "/textDocument/uri"))),
            "textDocument/hover" => self.hover(params),
            "textDocument/definition" => self.places(params, false),
            "textDocument/references" => self.places(params, true),
            "textDocument/codeAction" => self.code_actions(params),
            "workspace/executeCommand" => {
                let argument = params.pointer("/arguments/0").cloned().unwrap_or_default();
                self.command(text_of(params, "/command"), &argument);
                Value::Null
            }
            "v2/ai/makers" => self.makers(),
            "v2/ai/address" => self.ai_address(),
            "v2/ai/choose" => self.choose_ai(params),
            "v2/side/open" => self.side_open(text_of(params, "/nonce")),
            "v2/studio/open" => self.studio_open(text_of(params, "/nonce")),
            _ => return None,
        })
    }

    fn initialize(&mut self, params: &Value) -> Value {
        let folders = params
            .pointer("/workspaceFolders")
            .and_then(Value::as_array);
        let folders = folders.into_iter().flatten().map(|f| text_of(f, "/uri"));
        self.folders = folders.filter_map(uri::to_path).collect();
        if self.folders.is_empty() {
            self.folders = uri::to_path(text_of(params, "/rootUri"))
                .into_iter()
                .collect();
        }
        let options = params.pointer("/initializationOptions").cloned();
        self.settings = options
            .and_then(|options| serde_json::from_value(options).ok())
            .unwrap_or_default();
        json!({
            "capabilities": {
                "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                "codeLensProvider": {},
                "hoverProvider": true,
                "definitionProvider": true,
                "referencesProvider": true,
                "codeActionProvider": true,
                "documentFormattingProvider": true,
                "executeCommandProvider": {"commands": COMMANDS},
            },
            "serverInfo": {"name": "vector2-studio", "version": env!("CARGO_PKG_VERSION")},
        })
    }

    fn notification(&mut self, method: &str, params: &Value) -> bool {
        let address = text_of(params, "/textDocument/uri").to_string();
        match method {
            "exit" => return false,
            "initialized" => self.open_project(),
            "v2/settings" => {
                if let Ok(settings) = serde_json::from_value(params.clone()) {
                    self.settings = settings;
                    self.reload();
                }
            }
            "v2/debug/package" => self.debugging.package = Some(text_of(params, "/path").into()),
            "v2/debug/ended" => self.debugger_left(params["session"].as_u64()),
            "v2/ai/connected" => self.run_advise(Some("--status"), None),
            "v2/studio/event" => self.studio_event(params),
            "textDocument/didOpen" => {
                let text = text_of(params, "/textDocument/text").to_string();
                self.documents.set(address, text);
            }
            "textDocument/didChange" => {
                let changes = params.pointer("/contentChanges").and_then(Value::as_array);
                if let Some(last) = changes.and_then(|changes| changes.last()) {
                    self.documents
                        .set(address.clone(), text_of(last, "/text").to_string());
                    self.typed_in(&address);
                }
            }
            "textDocument/didClose" => {
                self.documents.close(&address);
                self.settled(&address);
            }
            "textDocument/didSave" => {
                self.settled(&address);
                self.saved(&address);
            }
            _ => {}
        }
        true
    }

    /// The path of a document below the project, with `/`.
    pub(super) fn relative(&self, address: &str) -> Option<String> {
        let root = &self.project.as_ref()?.root;
        let path = Documents::path(address)?;
        let mut up = path.as_path();
        while let Some(parent) = up.parent() {
            if uri::same(parent, root) {
                let below = path.components().skip(parent.components().count());
                let parts: Vec<_> = below.map(|c| c.as_os_str().to_string_lossy()).collect();
                return Some(parts.join("/"));
            }
            up = parent;
        }
        None
    }

    fn lenses(&self, address: &str) -> Vec<Value> {
        let found = (
            &self.explain,
            self.relative(address),
            self.documents.text(address),
        );
        let (Some(explain), Some(file), Some(text)) = found else {
            return Vec::new();
        };
        let can_call = !self.missing.contains_key("call");
        let dev = crate::project::argv::flavor(&self.settings.flavor) == "dev";
        features::lenses::lenses(explain, &file, text, can_call, dev)
    }

    fn hover(&self, params: &Value) -> Value {
        let address = text_of(params, "/textDocument/uri");
        let line = number_of(params, "/position/line");
        let character = number_of(params, "/position/character");
        let found = || {
            let text = self.documents.text(address)?;
            let word = documents::word_at(documents::line(text, line)?, character)?;
            let file = self.relative(address)?;
            features::hover::hover(self.explain.as_ref()?, &file, text, line, word)
        };
        found().map_or(
            Value::Null,
            |value| json!({"contents": {"kind": "markdown", "value": value}}),
        )
    }

    pub(super) fn location(&self, at: &Place) -> Option<Value> {
        let path = inside(&self.project.as_ref()?.root, &at.file)?;
        let text = self.documents.of_file(&path);
        let start = documents::position(text.as_deref(), at.line, at.column.max(1));
        Some(json!({"uri": uri::from_path(&path), "range": {"start": start, "end": start}}))
    }

    fn places(&self, params: &Value, references: bool) -> Value {
        let address = text_of(params, "/textDocument/uri");
        let line = number_of(params, "/position/line");
        let character = number_of(params, "/position/character");
        let word = self
            .documents
            .text(address)
            .and_then(|text| documents::word_at(documents::line(text, line)?, character));
        let (Some(word), Some(explain)) = (word, &self.explain) else {
            return json!([]);
        };
        let places = features::goto::places(explain, word, references);
        json!(
            places
                .into_iter()
                .filter_map(|at| self.location(at))
                .collect::<Vec<_>>()
        )
    }

    fn code_actions(&self, params: &Value) -> Value {
        let Some(project) = &self.project else {
            return json!([]);
        };
        let known = Known {
            root: &project.root,
            documents: &self.documents,
            checked: &self.checked,
        };
        let lines = (
            number_of(params, "/range/start/line"),
            number_of(params, "/range/end/line"),
        );
        let address = text_of(params, "/textDocument/uri");
        json!(features::problems::actions(&known, &self.problems, address, lines))
    }
}
