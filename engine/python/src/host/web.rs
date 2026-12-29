//! Web settings are read when the app is made and applied when its server starts.

use std::sync::Arc;

use pyo3::PyResult;
use v2_config::{CompressionSettings, Config, CorsSettings};
use v2_runtime::{App as Routes, Coding, Compression, Languages};
use v2_security::{CorsRules, Origins, WriteRule};

use super::doors::Recording;
use super::encoder::{ModuleEncoder, SERVICE};
use super::{languages, modules};
use crate::errors::{from_core, stop};

pub(super) struct Web {
    cors: Option<CorsSettings>,
    /// Set only when a module in use compresses.
    compression: Option<CompressionSettings>,
    languages: bool,
    session_cookie: Option<String>,
    /// `[pulse]`.
    pulse: Recording,
}

impl Web {
    /// The websites that may send a cookie: this server, and `[cors] origins`.
    pub fn origins(&self) -> Arc<Origins> {
        let listed = self.cors.as_ref().map_or(&[][..], |cors| &cors.origins);
        Arc::new(Origins::new(listed))
    }

    pub fn read(
        config: &mut Config,
        modules: Option<&modules::Plan>,
        session_cookie: Option<String>,
    ) -> PyResult<Self> {
        let cors = config.cors().map_err(from_core)?;
        let section = config.compression().map_err(from_core)?;
        let in_use = modules.is_some_and(|plan| plan.gives(SERVICE));
        let compression = match section {
            Some(section) if section.enabled && !in_use => stop!(
                "vector.toml has [compression], but no module in [modules] use compresses. Add \
                 \"compression\" to use after `vector2 install compression`, or set enabled = false."
            ),
            Some(section) => section.enabled.then_some(section),
            // In use without a section: the usual settings.
            None => in_use.then(CompressionSettings::default),
        };
        let pulse = Recording::read(config, modules.is_some_and(|plan| plan.gives("pulse.read/1")))?;
        let languages = modules.is_some_and(|plan| plan.gives(languages::INFO));
        Ok(Self {
            cors,
            compression,
            languages,
            session_cookie,
            pulse,
        })
    }

    /// What `engine.about/1` says of the recording of agent runs.
    pub fn agents_recorded(&self) -> (bool, bool) {
        self.pulse.agents()
    }

    /// The catalog shared by the route arguments and the HTTP response policy.
    pub fn languages(&self) -> PyResult<Option<Arc<Languages>>> {
        if self.languages {
            return languages::opened(&modules::current()?).map(Some);
        }
        Ok(None)
    }

    /// The app with these settings. It must have all its routes.
    pub fn apply(&self, app: Routes, languages: Option<Arc<Languages>>) -> PyResult<Routes> {
        let mut app = self.pulse.apply(app)?;
        if let Some(cookie) = &self.session_cookie {
            let origins = self.cors.as_ref().map_or(&[][..], |cors| &cors.origins);
            app = app.with_write_rule(WriteRule::new(cookie, origins));
        }
        if let Some(cors) = &self.cors {
            let rules = CorsRules {
                origins: cors.origins.clone(),
                methods: cors.methods.clone().unwrap_or_else(|| app.route_methods()),
                headers: cors.headers.clone().unwrap_or_else(|| app.route_headers()),
                expose: cors.expose.clone(),
                credentials: cors.credentials,
                max_age: cors.max_age,
            };
            app = match app.with_cors(rules) {
                Some(app) => app,
                None => stop!("vector.toml [cors]: a value cannot be sent in a header"),
            };
        }
        if let Some(settings) = &self.compression {
            let encoder = ModuleEncoder::new(&modules::current()?)?;
            let names = settings.codings.iter();
            let codings = names.filter_map(|name| Coding::from_name(name)).collect();
            app = app.with_compression(Compression::new(
                settings.threshold,
                codings,
                Arc::new(encoder),
            ));
        }
        if let Some(languages) = languages {
            app = app.with_languages(languages);
        }
        Ok(app)
    }
}
