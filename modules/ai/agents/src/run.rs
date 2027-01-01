//! The loop of one run: ask the model, run its tools with the rights of the user,
//! give the results back. Every step is stored before the next thing is done, so a
//! stopped run does nothing more and a crash is seen.

use std::time::Duration;

use tokio::time::{Instant, timeout};
use v2_db_use::Time;
use v2_sdk::Error;

use crate::book::{Allowance, Book};
use crate::declare::Agent;
use crate::memo::{Answered, Run, State, Step, Turn, written};
use crate::memory;
use crate::memory::meaning::{self, Embedder};
use crate::model::{Request, Said, request};
use crate::quote;
use crate::settings::AgentsSettings;
use crate::tool::{Target, Tool, is_object};
use crate::trace::{Trace, UNKNOWN_TOOL};
use crate::who::{Busy, Who};

/// The most bytes of all tool results of one run.
const MOST_RESULTS: usize = 200_000;

/// The model and the tools.
pub(crate) trait Doors {
    async fn chat(&self, who: &Who, request: Request) -> Result<Said, Error>;
    /// The tools as they are offered to the model now. Those of another server
    /// get their description here, or are left out.
    async fn offered(&self, _who: &Who, tools: Vec<&Tool>) -> Vec<Tool> {
        tools.into_iter().cloned().collect()
    }
    /// The status and the text of one tool call.
    async fn tool(&self, who: &Who, tool: &Tool, arguments: &str) -> Result<(i64, String), Error>;
    /// The embedding model of the notes; None when no agent recalls by meaning.
    fn embedder(&self) -> Option<&Embedder> {
        None
    }
    /// One vector for each text, as little-endian f32 bytes. The user of `who`
    /// is charged.
    async fn embed(&self, _who: &Who, _texts: &[&str]) -> Result<Vec<Vec<u8>>, Error> {
        Err(crate::errors::odd("ai.embed/1"))
    }
    /// Where runs are shown from; None when `[pulse]` records nothing.
    fn journal(&self) -> Option<&v2_agent_journal::Journal> {
        None
    }
    /// Never given any text of a note or a question.
    fn warn(&self, _message: &str) {}
}

/// What was said about the call that waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Nothing,
    /// The digest that was approved.
    Yes(String),
    No,
}

pub(crate) struct Loop<'a, B, D> {
    pub(crate) book: &'a B,
    pub(crate) doors: &'a D,
    pub(crate) settings: &'a AgentsSettings,
    pub(crate) busy: &'a Busy,
    /// Runs live over a restart, so they may wait for a yes.
    pub(crate) durable: bool,
}

/// What one go of a run holds: when it must end, and where its steps are told.
struct Go<'a> {
    ends: Instant,
    trace: &'a Trace<'a>,
}

/// Why the loop ends before the model is done.
enum End {
    /// Stored already, or somebody else has the run.
    Leave,
    /// A limit of the settings or of the declaration: its name, and the text.
    Limit(&'static str, &'static str),
    /// An error: its code, and the text.
    Fail(String, &'static str),
}

pub(crate) fn today() -> i64 {
    Time::now().0 / 86_400_000_000
}

impl<B: Book, D: Doors> Loop<'_, B, D> {
    /// Runs until the model answers, a tool waits, a limit is reached or the run is
    /// stopped. `run` is running under `token`.
    pub(crate) async fn drive(
        &self,
        who: &Who,
        agent: &Agent,
        run: Run,
        token: &str,
        said: Verdict,
    ) -> Result<Run, Error> {
        let trace = Trace::begin(self.doors.journal(), &run);
        let done = self.go(who, agent, run, token, said, &trace).await;
        trace.finish(done.as_ref());
        done
    }

    async fn go(
        &self,
        who: &Who,
        agent: &Agent,
        mut run: Run,
        token: &str,
        mut said: Verdict,
        trace: &Trace<'_>,
    ) -> Result<Run, Error> {
        let ends = Instant::now() + Duration::from_secs(u64::try_from(agent.seconds).unwrap_or(1));
        let lease = agent.seconds + 30;
        let going = Go { ends, trace };
        // Read once for each go and never stored in the run, so a forgotten note is
        // not given again. An agent without memory reads nothing.
        let notes = match agent.memory {
            0 => None,
            most => {
                let found = if agent.by_meaning {
                    let left = ends.saturating_duration_since(Instant::now());
                    meaning::recall(self.book, self.doors, who, &run.body.question, most, left).await?
                } else {
                    self.book.notes(&who.tenant, &who.user, most).await?
                };
                // The notes are input too: at most half of what one call may hold.
                let all = self.settings.max_result;
                memory::prompt(&found, agent.input.map_or(all, |input| all.min(input.room() / 2)))
            }
        };
        loop {
            let step = if run.pending().is_some() {
                self.call(who, agent, &mut run, token, &mut said, &going).await?
            } else {
                self.ask(who, agent, &mut run, token, notes.as_deref(), &going).await?
            };
            match step {
                Some(End::Leave) => break,
                Some(End::Limit(limit, why)) => {
                    trace.limit(limit);
                    run.state = State::Failed;
                    why.clone_into(&mut run.body.answer);
                }
                Some(End::Fail(code, why)) => {
                    trace.error(&code);
                    run.state = State::Failed;
                    why.clone_into(&mut run.body.answer);
                }
                None => {}
            }
            // A waiting run keeps its question open for the approval time.
            let keep = match run.state {
                State::Waiting => self.settings.approval_minutes * 60,
                _ => lease,
            };
            if !self.book.save(&who.tenant, &run, token, keep).await? {
                return Ok(self.book.get(&who.tenant, &run.id).await?.unwrap_or(run));
            }
            if run.state != State::Running {
                break;
            }
        }
        Ok(run)
    }

    /// One call of the model, with its tokens reserved first.
    async fn ask(
        &self,
        who: &Who,
        agent: &Agent,
        run: &mut Run,
        token: &str,
        notes: Option<&str>,
        &Go { ends, trace }: &Go<'_>,
    ) -> Result<Option<End>, Error> {
        if i64::try_from(run.body.turns.len()).unwrap_or(i64::MAX) >= agent.max_rounds {
            return Ok(Some(End::Limit("max_rounds", "The agent reached its limit of rounds (max_rounds).")));
        }
        let results = run.body.turns.iter().flat_map(|turn| &turn.results);
        if results.map(|one| one.text.len()).sum::<usize>() > MOST_RESULTS {
            return Ok(Some(End::Limit("max_results", "The tools gave back more data than one run may hold.")));
        }
        let left = ends.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(Some(End::Limit("seconds", "The agent ran out of time (seconds).")));
        }
        // Only what this user may use is offered. The engine checks again at each call.
        let offered: Vec<&Tool> = agent.tools.iter().filter(|tool| who.may(tool.allow.as_deref())).collect();
        let Ok(offered) = timeout(left, self.doors.offered(who, offered)).await else {
            return Ok(Some(End::Limit("seconds", "The agent ran out of time (seconds).")));
        };
        let request = request(agent, &offered.iter().collect::<Vec<_>>(), &run.body, notes);
        let estimate = request.input_bound.saturating_add(agent.max_output);
        let used = run.body.input.saturating_add(run.body.output);
        if used.saturating_add(estimate) > agent.max_tokens {
            return Ok(Some(End::Limit("max_tokens", "The agent reached the token limit of one run (max_tokens).")));
        }
        let day = today();
        let user = format!("u:{}", who.user);
        let limits = self.settings;
        let of_user = Allowance { who: &user, tokens: limits.user_tokens, calls: limits.user_calls };
        if !self.book.reserve(&who.tenant, day, &of_user, estimate).await? {
            return Ok(Some(End::Limit("user_day", "Your agent limit for today is used up ([agents] user_tokens, user_calls).")));
        }
        let calls = limits.user_calls.saturating_mul(10);
        let of_tenant = Allowance { who: "t", tokens: limits.tenant_tokens, calls };
        if !self.book.reserve(&who.tenant, day, &of_tenant, estimate).await? {
            self.book.settle(&who.tenant, day, &user, -estimate).await?;
            return Ok(Some(End::Limit("tenant_day", "The agent limit of your tenant for today is used up ([agents] tenant_tokens).")));
        }
        run.body.asked += 1;
        // A call that fails or is cancelled stays charged as reserved: its use is
        // unknown. The run is stored with it first, which also sees a stop.
        run.body.input += estimate;
        if !self.book.save(&who.tenant, run, token, agent.seconds + 30).await? {
            self.book.settle(&who.tenant, day, &user, -estimate).await?;
            self.book.settle(&who.tenant, day, "t", -estimate).await?;
            return Ok(Some(self.taken(who, run).await?));
        }
        for name in &request.cut {
            trace.cut(&written(name));
        }
        let step = trace.model();
        let said = match timeout(left, self.doors.chat(who, request)).await {
            Ok(Ok(said)) => said,
            Ok(Err(error)) => {
                trace.ended(step, "failed", Some(error.code()));
                let why = "The model could not be asked. The server log says why.";
                return Ok(Some(End::Fail(error.code().to_owned(), why)));
            }
            Err(_) => {
                trace.ended(step, "failed", None);
                return Ok(Some(End::Limit("seconds", "The agent ran out of time (seconds).")));
            }
        };
        trace.answered(step, said.input, said.output);
        let change = said.input.saturating_add(said.output) - estimate;
        self.book.settle(&who.tenant, day, &user, change).await?;
        self.book.settle(&who.tenant, day, "t", change).await?;
        run.body.input += said.input - estimate;
        run.body.output += said.output;
        trace.tokens(run.body.input, run.body.output);
        if said.calls.is_empty() {
            run.body.answer = said.text;
            run.state = State::Done;
        } else {
            let mut calls = said.calls;
            for call in &mut calls {
                // Arguments that are no object are not kept; the call is refused.
                if !is_object(&call.arguments) {
                    "null".clone_into(&mut call.arguments);
                }
            }
            run.body.turns.push(Turn { calls, results: Vec::new() });
        }
        Ok(None)
    }

    /// Somebody else has the run now, such as a stop: take what is stored.
    async fn taken(&self, who: &Who, run: &mut Run) -> Result<End, Error> {
        match self.book.get(&who.tenant, &run.id).await? {
            Some(stored) => *run = stored,
            // Stopped and removed while this worker held it.
            None => run.state = State::Stopped,
        }
        Ok(End::Leave)
    }

    fn answer(run: &mut Run, tool: &str, status: &str, text: String) {
        let Some(call) = run.pending().cloned() else { return };
        run.body.steps.push(Step { tool: tool.to_owned(), status: status.to_owned() });
        if let Some(turn) = run.body.turns.last_mut() {
            turn.results.push(Answered { id: call.id, name: call.name, text });
        }
        run.body.inflight = None;
    }

    /// The next call that has no result: refused, waiting, or run.
    async fn call(
        &self,
        who: &Who,
        agent: &Agent,
        run: &mut Run,
        token: &str,
        said: &mut Verdict,
        &Go { ends, trace }: &Go<'_>,
    ) -> Result<Option<End>, Error> {
        let Some(call) = run.pending().cloned() else { return Ok(None) };
        let place = run.body.turns.last().map_or(0, |turn| turn.results.len());
        let place = format!("{}:{place}", run.body.turns.len());
        // Only the next call was asked about, so an answer is used up here.
        let answered = std::mem::replace(said, Verdict::Nothing);
        let Some(tool) = agent.tools.iter().find(|tool| tool.model_name == call.name) else {
            let text = "Refused: you were not given this tool.".to_owned();
            // The name is the model's own words, so it is not kept.
            trace.guard(UNKNOWN_TOOL, "refused");
            Self::answer(run, &written(&call.name), "refused", text);
            return Ok(None);
        };
        if run.body.inflight.as_deref() == Some(place.as_str()) {
            let text = "E_UNCERTAIN: this command may have run before the server stopped. It was not run again. \
                        Check what it changed, or tell the user."
                .to_owned();
            trace.guard(&tool.name, "uncertain");
            Self::answer(run, &tool.name, "uncertain", text);
            return Ok(None);
        }
        if !who.may(tool.allow.as_deref()) {
            trace.guard(&tool.name, "refused");
            Self::answer(run, &tool.name, "refused", "Refused: the user may not use this tool.".to_owned());
            return Ok(None);
        }
        if !is_object(&call.arguments) {
            trace.guard(&tool.name, "refused");
            let text = "Refused: the arguments must be one JSON object of at most 8 KiB.".to_owned();
            Self::answer(run, &tool.name, "refused", text);
            return Ok(None);
        }
        if tool.ask {
            let digest = run.digest_of_pending().unwrap_or_default();
            match answered {
                Verdict::No => {
                    Self::answer(run, &tool.name, "declined", "The user said no to this call.".to_owned());
                    return Ok(None);
                }
                Verdict::Yes(approved) if approved == digest => {}
                _ if self.durable => {
                    trace.asked(&tool.name, &call.arguments);
                    run.digest = digest;
                    run.state = State::Waiting;
                    return Ok(None);
                }
                _ => {
                    trace.guard(&tool.name, "refused");
                    Self::answer(run, &tool.name, "refused", "Refused: no approval can be asked here.".to_owned());
                    return Ok(None);
                }
            }
        }
        let left = ends.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(Some(End::Limit("seconds", "The agent ran out of time (seconds).")));
        }
        // Stored before the call: a stop is seen, and a crash leaves the mark.
        run.body.inflight = tool.writes.then_some(place);
        if !self.book.save(&who.tenant, run, token, agent.seconds + 30).await? {
            return Ok(Some(self.taken(who, run).await?));
        }
        let step = trace.tool(&tool.name, &call.arguments);
        let ran = {
            let _held = self.busy.enter(who);
            timeout(left, async {
                match tool.target {
                    Target::Remember => {
                        memory::call(self.book, self.doors, who, self.settings.memory(), &call.arguments).await
                    }
                    _ => self.doors.tool(who, tool, &call.arguments).await,
                }
            })
            .await
        };
        let most = self.settings.max_result;
        let (status, text) = match ran {
            Ok(Ok((status, data))) => {
                // A command that broke on the server may have done a part.
                let word = match status {
                    ..400 => "done",
                    500.. if tool.writes => "uncertain",
                    _ => "failed",
                };
                (word, quote::result(&tool.name, status, &data, most))
            }
            Ok(Err(_)) | Err(_) if tool.writes => (
                "uncertain",
                "E_UNCERTAIN: the command may have run. Do not call it again; tell the user.".to_owned(),
            ),
            Ok(Err(_)) | Err(_) => ("failed", "The tool could not be run.".to_owned()),
        };
        trace.ended(step, status, None);
        Self::answer(run, &tool.name, status, text);
        Ok(None)
    }
}
