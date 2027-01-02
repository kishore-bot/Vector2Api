//! What the tabs "App" and "Logs" of the page send.

use serde::Deserialize;
use serde_json::Value;

use super::Server;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ViewEvent {
    App {
        #[serde(rename = "do")]
        what: String,
    },
    AppPause,
    AppRequest {
        id: String,
    },
    LogQuery {
        text: String,
        #[serde(default)]
        keep: bool,
    },
    LogPause,
    LogClear,
    LogCopy,
    LogAsk {
        line: String,
    },
    InspectRange {
        range: String,
    },
    InspectRequest {
        number: String,
    },
    InspectPause,
    InspectPart {
        part: String,
    },
    InspectJobs,
    InspectSlow,
    InspectLine {
        number: String,
    },
    InspectDb {
        #[serde(rename = "do")]
        what: String,
        #[serde(default)]
        value: String,
    },
    InspectJob {
        #[serde(rename = "do")]
        what: String,
        id: String,
    },
}

impl Server {
    /// `false`: the event is of another part of the page.
    pub(super) fn view_event(&mut self, params: &Value) -> bool {
        let Ok(event) = ViewEvent::deserialize(params) else {
            return false;
        };
        match event {
            ViewEvent::App { what } => match what.as_str() {
                "run" => {
                    self.without_debugger();
                    self.run_app();
                }
                "stop" => self.stop_app(false),
                "restart" => self.stop_app(true),
                _ => {}
            },
            ViewEvent::AppPause => self.app_pause(),
            ViewEvent::AppRequest { id } => self.log_of_request(&id),
            ViewEvent::LogQuery { text, keep } => self.log_query(&text, keep),
            ViewEvent::LogPause => self.log_pause(),
            ViewEvent::LogClear => self.log_clear(),
            ViewEvent::LogCopy => self.log_copy(),
            ViewEvent::LogAsk { line } => {
                if let Ok(number) = line.parse() {
                    self.log_ask(number);
                }
            }
            ViewEvent::InspectRange { range } => self.inspect_range(&range),
            ViewEvent::InspectRequest { number } => {
                if let Ok(number) = number.parse() {
                    self.inspect_request(number);
                }
            }
            ViewEvent::InspectPause => self.inspect_pause(),
            ViewEvent::InspectPart { part } => self.inspect_part(&part),
            ViewEvent::InspectJobs => self.inspect_refresh(),
            ViewEvent::InspectSlow => self.inspect_look(),
            ViewEvent::InspectLine { number } => {
                if let Ok(number) = number.parse() {
                    self.inspect_line(number);
                }
            }
            ViewEvent::InspectDb { what, value } => self.inspect_db(&what, &value),
            ViewEvent::InspectJob { what, id } => self.inspect_job(&what, &id),
        }
        true
    }
}
