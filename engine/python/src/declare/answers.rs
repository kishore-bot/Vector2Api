//! All that one route says about its answers: `success=`, `answer=` and
//! `errors=`. Made into bytes once, so a request only copies them.

use std::sync::Arc;

use v2_runtime::{AnswerForm, AnswerFrame};

use super::raised::Raised;
use super::success::Success;
use super::wrapper::{Role, Wrapper};

pub(crate) struct Answers {
    pub success: Success,
    pub wrapper: Option<Wrapper>,
    pub errors: Vec<Raised>,
    /// The media types of answers that are not JSON.
    pub content: Vec<String>,
    /// The method may answer a `Redirect`.
    pub redirect: bool,
    /// The schema of the form that the route takes.
    pub form: Option<serde_json::Value>,
}

impl Answers {
    /// What the engine does with each answer. None: nothing, the route answers
    /// as one without these words.
    pub fn form(&self) -> Option<Arc<AnswerForm>> {
        let success = &self.success;
        let status = Some(success.status).filter(|status| *status != http::StatusCode::OK);
        if status.is_none() && success.headers.is_empty() && self.wrapper.is_none() {
            return None;
        }
        let frame = match &self.wrapper {
            _ if success.status == http::StatusCode::NO_CONTENT => AnswerFrame::Empty,
            Some(wrapper) => {
                let (before, after) = wrapper.around(&success.message);
                AnswerFrame::Around(before.into(), after.into())
            }
            None => AnswerFrame::Keep,
        };
        Some(Arc::new(AnswerForm {
            status,
            headers: success.headers.clone(),
            location: success.location.clone(),
            frame,
            refusals: self.wrapper.as_ref().map(|wrapper| Arc::new(wrapper.refusals())),
        }))
    }

    /// Whether the route names this error class, or one above it.
    pub fn names(&self, error: &pyo3::Bound<'_, pyo3::PyAny>) -> bool {
        use pyo3::types::PyAnyMethods;
        self.errors.iter().any(|one| error.is_instance(one.class.bind(error.py())).unwrap_or(false))
    }

    /// The words of `engine.routes/1`, for OpenAPI, as JSON.
    pub fn told(&self) -> String {
        let success = &self.success;
        let headers: Vec<_> = success
            .headers
            .iter()
            .map(|(name, value)| [name.as_str(), value.to_str().unwrap_or_default()])
            .collect();
        let errors: Vec<_> = self
            .errors
            .iter()
            .map(|one| {
                serde_json::json!({"name": one.name, "status": one.status, "code": one.code, "text": one.text})
            })
            .collect();
        let mut told = serde_json::json!({
            "status": success.status.as_u16(),
            "headers": headers,
            "location": success.location.is_some(),
            "errors": errors,
        });
        if !self.content.is_empty() {
            told["content"] = serde_json::json!(self.content);
        }
        if self.redirect {
            told["redirect"] = serde_json::json!(true);
        }
        if let Some(form) = &self.form {
            told["form"] = form.clone();
        }
        if let Some(wrapper) = &self.wrapper {
            let field = |role| {
                wrapper.fields.iter().find(|one| one.1 == role).map(|one| one.0.clone())
            };
            told["wrapper"] = serde_json::json!({
                "name": wrapper.name,
                "order": wrapper.fields.iter().map(|one| &one.0).collect::<Vec<_>>(),
                "success": field(Role::Success),
                "message": field(Role::Message),
                "data": field(Role::Data),
                "text": success.message,
            });
        }
        told.to_string()
    }
}
