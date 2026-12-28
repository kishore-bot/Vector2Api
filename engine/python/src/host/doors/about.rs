//! `engine.about/1`: what a module may know of the app. It answers at once:
//! `[flavor TEXT, workers INT, request_deadline_ms INT, max_body INT, drain_ms INT,
//! agents_recorded BOOL, agent_texts BOOL]`. New values go at the end.

use std::time::Duration;

use v2_abi::{Answer, FAILED, OK};
use v2_loader::{Owned, cell_answer, failure};

use crate::host::app::App;

/// The settings of the app that a module checks its own against.
pub(crate) struct About {
    pub flavor: String,
    pub workers: u16,
    pub request_deadline: Duration,
    pub max_body: usize,
    pub drain: Duration,
    /// `[pulse]`: agent runs are recorded, and with their texts.
    pub agents: (bool, bool),
}

impl About {
    pub(crate) fn of(app: &App) -> Self {
        Self {
            flavor: app.flavor.clone(),
            workers: app.server.workers,
            request_deadline: app.limits.request_deadline,
            max_body: app.limits.max_body_bytes,
            drain: app.limits.drain,
            agents: app.web.agents_recorded(),
        }
    }
}

fn millis(time: Duration) -> Owned {
    Owned::Int(i64::try_from(time.as_millis()).unwrap_or(i64::MAX))
}

pub(super) fn answer(about: Option<&About>) -> Answer {
    let Some(about) = about else {
        return failure(FAILED, "unavailable", "the app is not running yet. Ask in `ready` or later");
    };
    let values = vec![
        Owned::Text(about.flavor.clone()),
        Owned::Int(i64::from(about.workers)),
        millis(about.request_deadline),
        Owned::Int(i64::try_from(about.max_body).unwrap_or(i64::MAX)),
        millis(about.drain),
        Owned::Bool(about.agents.0),
        Owned::Bool(about.agents.1),
    ];
    cell_answer(OK, Owned::List(values))
}
