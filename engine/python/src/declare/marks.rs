//! What the decorators of `vector2.declare` leave on classes and functions.

use pyo3::prelude::*;

pub(crate) const UNIT: &str = "__vector_unit__";
pub(crate) const PROVIDER: &str = "__vector_provider__";
pub(crate) const OPERATION: &str = "__vector_operation__";
pub(crate) const HOOK: &str = "__vector_hook__";
/// Left by `vector2.declare.starts_alone`: how the app writes the mark.
pub(crate) const ALONE: &str = "__vector_alone__";
pub(crate) const SECTION: &str = "__vector_section__";
pub(crate) const VERSION: &str = "__vector_version__";
pub(crate) const ROLE: &str = "__vector_role__";
pub(crate) const CONTRACT: &str = "__vector_contract__";
/// `(classes, status)` of `@on_error`.
pub(crate) const ON_ERROR: &str = "__vector_on_error__";
/// `(module, options)` on a method that a module runs ("work").
pub(crate) const WORK: &str = "__vector_work__";
/// `(module, options)`: the module has a step before and after this handler.
pub(crate) const DOOR: &str = "__vector_door__";

#[derive(FromPyObject)]
pub(crate) struct UnitMark<'py> {
    pub path: Option<String>,
    pub max_inflight: Option<i64>,
    pub guards: Bound<'py, PyAny>,
    pub around: Bound<'py, PyAny>,
    pub answer: Option<Bound<'py, PyAny>>,
    pub json_names: Option<String>,
    pub lock: Option<Bound<'py, PyAny>>,
    /// The group of the routes on the API page.
    pub tag: Option<String>,
    /// The line about that group.
    pub about: Option<String>,
}

#[derive(FromPyObject)]
pub(crate) struct ProviderMark<'py> {
    pub scope: String,
    pub name: Option<String>,
    pub gives: Option<Bound<'py, PyAny>>,
    pub flavor: Option<Flavors>,
    /// Made empty, and filled before the first call that reaches it.
    pub lazy: bool,
}

/// `@service` and `@repo`.
#[derive(FromPyObject)]
pub(crate) struct RoleMark {
    /// "service" or "repo"
    pub role: String,
    pub flavor: Option<Flavors>,
    pub lazy: bool,
}

#[derive(FromPyObject)]
pub(crate) enum Flavors {
    One(String),
    Many(Vec<String>),
}

#[derive(FromPyObject)]
pub(crate) struct OperationMark<'py> {
    pub method: String,
    pub path: Option<String>,
    pub public: bool,
    /// A permission name, `SIGNED_IN` or nothing. See `declare::access`.
    pub allow: Option<Bound<'py, PyAny>>,
    pub streams: bool,
    pub essential: bool,
    pub etag: bool,
    pub rate: Option<Bound<'py, PyAny>>,
    pub adaptive: Option<Bound<'py, PyAny>>,
    pub share: bool,
    pub session: bool,
    /// `@raw`: the request as it came.
    pub raw: bool,
    pub once: bool,
    /// `...`: as the unit says. See `declare::lock`.
    pub lock: Bound<'py, PyAny>,
    /// `Ok()`, `Created()`, `Accepted()` or `NoContent()`.
    pub success: Option<Bound<'py, PyAny>>,
    pub errors: Bound<'py, PyAny>,
    /// The wrapper, `Plain` or nothing: then the unit, feature or app says it.
    pub answer: Option<Bound<'py, PyAny>>,
    /// `fresh="5m"`: the most seconds since the login, as text.
    pub fresh: Option<String>,
}

impl OperationMark<'_> {
    /// Whether anything stands in the brackets of `@query(...)`. A new option of a
    /// mark goes in here too, so that a contract does not take it and do nothing.
    pub fn has_options(&self) -> PyResult<bool> {
        Ok(self.path.is_some()
            || self.public
            || self.allow.is_some()
            || self.streams
            || self.essential
            || self.etag
            || self.rate.is_some()
            || self.adaptive.is_some()
            || self.share
            || self.session
            || self.raw
            || self.once
            || !self.lock.is(pyo3::types::PyEllipsis::get(self.lock.py()))
            || self.success.is_some()
            || self.errors.is_truthy()?
            || self.answer.is_some()
            || self.fresh.is_some()
            || !["GET", "POST"].contains(&&*self.method))
    }
}

#[derive(FromPyObject)]
pub(crate) struct VersionMark<'py> {
    pub number: Bound<'py, PyAny>,
    pub deprecated: Option<Bound<'py, PyAny>>,
    pub sunset: Option<Bound<'py, PyAny>>,
    /// The mark that was there, when `@versioned` is used twice.
    pub before: Option<Bound<'py, PyAny>>,
}

#[derive(FromPyObject)]
pub(crate) struct HookMark {
    /// "start" or "stop"
    pub when: String,
    pub timeout: f64,
    /// Not beside the version before, under `vector2 dev`.
    pub alone: bool,
}
