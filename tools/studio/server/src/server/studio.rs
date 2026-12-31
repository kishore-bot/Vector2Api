//! The Studio page: events come in, finished HTML goes out, calls are sent.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use v2_studio_format::Call;

use super::{Pending, Server};
use crate::project::argv;
use crate::read;
use crate::run::tool::{Done, Spec};
use crate::safety::ask::{Action, question};
use crate::safety::token::Token;
use crate::studio::answer::{answer, notice};
use crate::studio::html::Html;
use crate::studio::log_data::set_zone;
use crate::studio::pieces::empty;
use crate::studio::{form, page, request};

/// No `Debug`: it holds the token.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PageEvent {
    Select {
        route: String,
    },
    Filter {
        text: String,
    },
    Goto {
        route: String,
    },
    Curl {
        route: String,
    },
    DebugAgain {
        route: String,
    },
    Advise {
        id: String,
    },
    Show {
        id: String,
    },
    Step {
        id: String,
        step: String,
    },
    Apply {
        id: String,
        idea: String,
    },
    Ignore {
        id: String,
    },
    Ai {
        id: String,
    },
    AiShow,
    /// Yes or no to Vector2 AI, by a click of the developer.
    AiAllow,
    AiForbid,
    AiAsk {
        /// Added by the extension from the secret storage, never by the page.
        #[serde(default)]
        key: Option<String>,
        /// The address the key was stored for, added with it.
        #[serde(default)]
        address: Option<String>,
    },
    AiApply {
        id: String,
    },
    ChatAsk {
        question: String,
        /// Added by the extension, never by the page.
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        address: Option<String>,
    },
    ChatShow {
        question: String,
    },
    ChatStop,
    ChatNew,
    Tab {
        name: String,
        /// Minutes from UTC to the clock of the page.
        #[serde(default)]
        zone: i32,
    },
    AgentOpen {
        run: String,
    },
    Send {
        route: String,
        #[serde(default)]
        fields: BTreeMap<String, String>,
        /// Added by the extension from the secret storage, never by the page.
        #[serde(default)]
        token: Option<String>,
    },
}

impl Server {
    fn list(&self) -> Html {
        match (&self.explain, self.message()) {
            (Some(explain), _) => page::routes(explain, &self.filter),
            (None, message) => notice(&message.unwrap_or_default()),
        }
    }

    fn form(&self) -> Html {
        let found = self.selected.as_deref().and_then(|id| self.route(id));
        match found {
            Some(route) => {
                let can_call = self
                    .missing
                    .get("call")
                    .map_or(Ok(()), |text| Err(text.as_str()));
                form::form(
                    route,
                    &self.settings.identities,
                    &self.destination().0,
                    can_call,
                )
            }
            None => {
                let mut html = Html::new();
                empty(&mut html, "Choose a route to call it.");
                html
            }
        }
    }

    /// Only a changed form is put in: what is typed stays.
    fn patch_form(&mut self) {
        let form = self.form().finish();
        if form != self.shown_form {
            self.notify("v2/studio/patch", json!({"region": "form", "html": form}));
            self.shown_form = form;
        }
    }

    pub(super) fn patch(&mut self, region: &str, html: Html) {
        self.notify(
            "v2/studio/patch",
            json!({"region": region, "html": html.finish()}),
        );
    }

    pub(super) fn studio_open(&mut self, nonce: &str) -> Value {
        // A new page starts on its first tab.
        self.chose_tab("routes");
        self.reset_logs();
        let form = self.form();
        self.shown_form = form.clone().finish();
        let (list, detail) = self.advisor();
        self.shown_advice = (list.clone().finish(), detail.clone().finish());
        let ai = self.assistant();
        // The tokens of today and whether an AI is set up.
        self.run_advise(Some("--status"), None);
        json!({"html": page::page(nonce, &self.list(), &form, &list, &detail).replacen(page::AI_PLACE, &ai, 1)})
    }

    /// New knowledge of the app.
    pub(super) fn refresh_studio(&mut self) {
        let list = self.list();
        self.patch("routes", list);
        self.patch_form();
    }

    pub(super) fn studio_event(&mut self, params: &Value) {
        if self.view_event(params) {
            return;
        }
        let Ok(event) = serde_json::from_value::<PageEvent>(params.clone()) else {
            return;
        };
        match event {
            PageEvent::Select { route } => {
                self.forget_again();
                self.selected = Some(route);
                self.patch_form();
                self.patch("answer", Html::new());
            }
            PageEvent::Filter { text } => {
                self.filter = text;
                let list = self.list();
                self.patch("routes", list);
            }
            PageEvent::Goto { route } => {
                if let Some(at) = self.route(&route).map(|r| r.at.clone()) {
                    self.go(&at);
                }
            }
            PageEvent::Curl { route } => self.copy_curl(&route),
            PageEvent::DebugAgain { route } => self.debug_again(&route),
            PageEvent::Advise { id } => self.advise(id),
            PageEvent::Show { id } => self.show_suggestion(&id, None),
            PageEvent::Step { id, step } => {
                if let Ok(step) = step.parse() {
                    self.show_suggestion(&id, Some(step));
                }
            }
            PageEvent::Apply { id, idea } => {
                if let Ok(idea) = idea.parse() {
                    self.apply(&id, Some(idea));
                }
            }
            PageEvent::Ignore { id } => self.ask_reason(&id),
            PageEvent::Ai { id } => self.copy_for_agent(&id),
            PageEvent::ChatAsk { question, key, address } => {
                if let Some(key) = self.keyed(key, address) {
                    self.chat_ask(&question, false, key);
                }
            }
            PageEvent::ChatShow { question } => self.chat_ask(&question, true, None),
            PageEvent::ChatStop => self.chat_stop(),
            PageEvent::ChatNew => self.chat_new(),
            PageEvent::AiShow => self.run_advise(Some("--show"), None),
            PageEvent::AiAllow => self.run_advise(Some("--allow"), None),
            PageEvent::AiForbid => self.run_advise(Some("--forbid"), None),
            PageEvent::AiAsk { key, address } => {
                if let Some(key) = self.keyed(key, address) {
                    self.run_advise(None, key);
                }
            }
            PageEvent::AiApply { id } => {
                if let Ok(number) = id.parse() {
                    self.apply_ai(number);
                }
            }
            PageEvent::Tab { name, zone } => {
                set_zone(zone);
                self.chose_tab(&name);
            }
            PageEvent::AgentOpen { run } => self.open_run(run),
            PageEvent::Send {
                route,
                fields,
                token,
            } => {
                self.forget_again();
                let token = token.and_then(Token::new);
                if let Err(why) = self.prepare_call(&route, &fields, token) {
                    self.patch("answer", notice(&why));
                }
            }
        }
    }

    fn prepare_call(
        &mut self,
        id: &str,
        fields: &BTreeMap<String, String>,
        token: Option<Token>,
    ) -> Result<(), String> {
        let route = self.route(id).ok_or("This route is not there any more.")?;
        let request = request::build(route, fields)?;
        let (url, flavor) = self.destination();
        let asked = question(Action::Call, &url, flavor)?;
        let args = argv::call(
            &request.method,
            &request.path,
            &url,
            &self.settings.target,
            flavor,
        )?;
        let mut spec = self
            .spec(args)
            .ok_or_else(|| self.message().unwrap_or_default())?;
        spec.input = request.body;
        if self.debugging.on {
            spec.args.push(format!("--wait={}", super::debugging::LOOK));
        }
        if let Some(token) = &token {
            spec.env.push(("VECTOR_TOKEN", token.secret().to_string()));
        }
        let route = id.to_owned();
        match asked {
            None => self.send_call(spec, token, route),
            Some(text) => {
                self.patch("answer", notice("Waiting for your answer."));
                self.confirm(&text, Pending::Call(spec, token, route));
            }
        }
        Ok(())
    }

    pub(super) fn not_sent(&mut self) {
        self.patch("answer", notice("Not sent."));
    }

    pub(super) fn send_call(&mut self, spec: Spec, token: Option<Token>, route: String) {
        self.patch("answer", notice("Sending..."));
        // A little more than the command waits itself.
        let limit = if self.debugging.on { u64::from(super::debugging::LOOK) + 60 } else { 60 };
        self.caller.give((spec, token, route, limit));
    }

    pub(super) fn called(&mut self, done: &Done, token: Option<&Token>, route: &str) {
        let hidden = |text: &str| token.map_or_else(|| text.to_string(), |t| t.hide(text));
        match read::answer::<Call>(&done.out) {
            Ok(call) => {
                let dev = argv::flavor(&self.settings.flavor) == "dev";
                let handled = self.route(route).is_some_and(|one| !one.handler.is_empty());
                let html = answer(&call, token, (dev && handled).then_some(route));
                self.patch("answer", html);
            }
            Err(refused) => {
                let safe = Done {
                    errors: hidden(&done.errors),
                    out: String::new(),
                    timed_out: done.timed_out,
                    code: done.code,
                    dropped: false,
                    started: done.started,
                };
                // A parse error can quote the output, and so the token.
                let refused = match refused {
                    read::Refused::Broken(why) => read::Refused::Broken(hidden(&why)),
                    other => other,
                };
                let text = self.refused("call", &refused, &safe);
                self.patch("answer", notice(&text));
                self.patch_form();
            }
        }
    }
}
