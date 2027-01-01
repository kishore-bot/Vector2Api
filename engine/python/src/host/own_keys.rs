//! The settings that the engine fills in for every module by itself, so that the
//! user cannot replace them.

use pyo3::prelude::*;
use v2_config::{Config, SERVICE_VARIABLE};
use v2_loader::{Manifest, Section, Value};

use super::of_service;
use crate::errors::stop;

/// What is the same for every module of the app.
pub(super) struct OwnKeys {
    folder: String,
    flavor: String,
    /// The service of a split app that runs here. A name in an app that is not
    /// split stops the start, in `remote::part`.
    service: Option<String>,
}

impl OwnKeys {
    pub(super) fn new(folder: &str, flavor: &str) -> Self {
        let service = std::env::var(SERVICE_VARIABLE).ok().filter(|name| !name.is_empty());
        Self { folder: folder.into(), flavor: flavor.into(), service }
    }

    /// The section of a module, with the settings of this service in their place.
    pub(super) fn table(&self, config: &mut Config, module: &Manifest) -> PyResult<Option<toml::Table>> {
        of_service::table(config, module, self.service.as_deref())
    }

    /// Puts the folder of the app and the flavor first, in every way the module is
    /// opened, and the service for a module that asks for it (`service = true`).
    pub(super) fn put(&self, section: &mut Section, name: &str, service: bool) -> PyResult<()> {
        if section.has("folder") {
            stop!("[{name}] has the key folder, which the engine fills in by itself. The module has another key, such as dir.");
        } else if section.has("flavor") {
            stop!("[{name}] has the key flavor, which the engine fills in by itself. Choose it with --flavor.");
        } else if service && section.has("service") {
            stop!("[{name}] has the key service, which the engine fills in by itself. Choose it with --service.");
        }
        if let Some(own) = self.service.as_ref().filter(|_| service) {
            section.prepend("service", Value::Text(own.clone()));
        }
        section.prepend("flavor", Value::Text(self.flavor.clone()));
        section.prepend("folder", Value::Text(self.folder.clone()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_module_that_asks_learns_the_service() {
        let keys = OwnKeys { folder: "/app".into(), flavor: "dev".into(), service: Some("billing".into()) };
        for asks in [true, false] {
            let mut section = Section::empty();
            keys.put(&mut section, "events", asks).expect("no key of the engine is there");
            assert!(section.has("folder") && section.has("flavor"));
            assert_eq!(section.has("service"), asks);
        }
        let whole = OwnKeys { folder: "/app".into(), flavor: "dev".into(), service: None };
        let mut section = Section::empty();
        whole.put(&mut section, "events", true).expect("good");
        assert!(!section.has("service"), "the app is not split");
    }
}
