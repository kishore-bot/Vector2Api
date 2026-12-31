//! Binds the language catalog when a worker opens its modules.

use std::sync::{Arc, Weak};

use pyo3::PyResult;
use v2_abi::{Cell, Value, shape};
use v2_loader::Set;
use v2_runtime::{LanguageCatalog, Languages};

use super::modules;
use crate::errors::StartupError;

pub(super) const INFO: &str = "languages.info/1";
const CHOOSE: &str = "languages.choose/1";
const ERROR: &str = "languages.error/1";
const MAX_LOCALES: usize = 64;
const MAX_TAG: usize = 64;
const MAX_MESSAGE: usize = 4096;

struct ModuleLanguages {
    set: Weak<Set>,
    choose: u32,
    message: u32,
}

pub(super) fn opened(set: &Arc<Set>) -> PyResult<Arc<Languages>> {
    let info = modules::target(set, INFO, "")?;
    let choose = modules::target(set, CHOOSE, "")?;
    let message = modules::target(set, ERROR, "")?;
    let args = Cell::list(&[]).map_err(|_| bad_info())?;
    let info = set.call_now(info, &args).map_err(|_| bad_info())?;
    if info.shape() != shape::CELL {
        return Err(bad_info());
    }
    let Value::List(tags) = info.cell() else {
        return Err(bad_info());
    };
    if !(1..=MAX_LOCALES).contains(&tags.len()) {
        return Err(bad_info());
    }
    let tags = tags.iter().map(|tag| match tag.get() {
        Value::Text(text) if text.len() <= MAX_TAG => Ok(text.to_owned()),
        _ => Err(bad_info()),
    }).collect::<PyResult<Vec<_>>>()?;
    let catalog = Arc::new(ModuleLanguages { set: Arc::downgrade(set), choose, message });
    Languages::new(tags, catalog).map(Arc::new).ok_or_else(bad_info)
}

fn bad_info() -> pyo3::PyErr {
    StartupError::new_err("languages.info/1 must give distinct language tags with the fallback first")
}

impl LanguageCatalog for ModuleLanguages {
    fn choose(&self, accept: &str) -> Option<String> {
        self.text(self.choose, &[Cell::text(accept).ok()?], MAX_TAG)
    }

    fn message(&self, tag: &str, code: &str) -> Option<String> {
        self.text(self.message, &[Cell::text(tag).ok()?, Cell::text(code).ok()?], MAX_MESSAGE)
    }

    fn rule(&self, tag: &str, rule: &str, limit: Option<&str>) -> Option<String> {
        // `error.rule.NAME` of the catalog, with its `{limit}`.
        let key = format!("rule.{rule}");
        let limit = limit.map_or(Ok(Cell::NULL), Cell::text).ok()?;
        self.text(self.message, &[Cell::text(tag).ok()?, Cell::text(&key).ok()?, limit], MAX_MESSAGE)
    }
}

impl ModuleLanguages {
    fn text(&self, target: u32, values: &[Cell<'_>], limit: usize) -> Option<String> {
        let set = self.set.upgrade()?;
        let args = Cell::list(values).ok()?;
        let answer = set.call_now(target, &args).ok()?;
        if answer.shape() != shape::CELL {
            return None;
        }
        match answer.cell() {
            Value::Text(text) if text.len() <= limit => Some(text.to_owned()),
            _ => None,
        }
    }
}
