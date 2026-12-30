//! "Connect an AI": what a choice changes in `vector.toml`. The editor makes the
//! change and keeps the key; nothing here sees it.

use serde_json::{Value, json};

use super::Server;
use crate::features::change::read;
use crate::features::makers::{BUILT_IN, MAKERS, Maker, choose};
use crate::lsp::documents::position;
use crate::lsp::uri;
use crate::project::argv;

/// A byte of `text` as a place of the editor.
fn place(text: &str, at: usize) -> Value {
    let before = &text[..at];
    let start = before.rfind('\n').map_or(0, |end| end + 1);
    let line = before.matches('\n').count() + 1;
    let column = before[start..].chars().count() + 1;
    let small = |number: usize| u32::try_from(number).unwrap_or(u32::MAX);
    position(Some(text), small(line), small(column))
}

impl Server {
    pub(super) fn makers(&self) -> Value {
        let own = self.ai_open().then_some(&BUILT_IN);
        json!(own.into_iter().chain(&MAKERS).collect::<Vec<&Maker>>())
    }

    /// `files` for the one gate of the editor and the `address` of the choice, or
    /// `error` with the reason.
    pub(super) fn choose_ai(&self, params: &Value) -> Value {
        match self.chosen(params) {
            Ok((files, address)) => json!({"files": files, "address": address}),
            Err(error) => json!({"error": error}),
        }
    }

    fn chosen(&self, params: &Value) -> Result<(Vec<Value>, &'static str), String> {
        let text_of = |name: &str| params.get(name).and_then(Value::as_str).unwrap_or_default();
        let maker = MAKERS.iter().chain([&BUILT_IN]).find(|one| one.id == text_of("maker")).ok_or("This AI is not known.")?;
        let project = self.project.as_ref().ok_or(super::messages::NO_PROJECT)?;
        let path = project.root.join("vector.toml");
        if self.documents.unsaved(&path) {
            return Err("vector.toml has changes that are not saved. Save it first.".into());
        }
        let text = read(&path).ok_or("vector.toml cannot be read.")?;
        let flavor = argv::flavor(&self.settings.flavor);
        let Some((span, new)) = choose(&text, flavor, maker, text_of("model"))? else {
            return Ok((Vec::new(), maker.address()));
        };
        let range = json!({"start": place(&text, span.start), "end": place(&text, span.end)});
        let files = vec![json!({
            "uri": uri::from_path(&path),
            "expect": text,
            "edits": [{"range": range, "newText": new}],
        })];
        Ok((files, maker.address()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::place;

    #[test]
    fn places_count_lines_from_0_and_reach_the_end() {
        let text = "a\nü𝄞b\n";
        assert_eq!(place(text, 0), json!({"line": 0, "character": 0}));
        assert_eq!(place(text, 2), json!({"line": 1, "character": 0}));
        assert_eq!(place(text, 8), json!({"line": 1, "character": 3}));
        assert_eq!(place(text, text.len()), json!({"line": 2, "character": 0}));
        assert_eq!(place("[app]", 5), json!({"line": 0, "character": 5}));
    }
}
