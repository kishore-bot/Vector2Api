//! What a user does with runs: start, go on, say yes or no, stop, look. Every run
//! is looked up in the tenant of the caller, and belongs to one user.

use v2_sdk::Error;

use crate::book::{Book, Claim};
use crate::declare::Agent;
use crate::errors::{conflict, forbidden, invalid, no_run};
use crate::memo::{Body, Run, State};
use crate::run::{Doors, Loop, Verdict};
use crate::trace;
use crate::who::Who;

/// The longest question.
const MOST_QUESTION: usize = 16 * 1024;

struct Gone<'a, B: Book> {
    book: &'a B,
    tenant: &'a str,
    id: String,
}

impl<B: Book> Drop for Gone<'_, B> {
    fn drop(&mut self) {
        self.book.forget(self.tenant, &self.id);
    }
}

impl<B: Book, D: Doors> Loop<'_, B, D> {
    pub(crate) async fn start(&self, who: &Who, agent: &Agent, question: &str, token: &str) -> Result<Run, Error> {
        if question.trim().is_empty() || question.len() > MOST_QUESTION || question.contains('\0') {
            return Err(invalid("Ask with a text of 1 to 16384 bytes."));
        }
        let mut run = Run {
            user: who.user.clone(),
            agent: agent.name.clone(),
            body: Body { question: question.to_owned(), ..Body::default() },
            ..Run::default()
        };
        run.id = self.book.create(&who.tenant, &run, token, agent.seconds + 30).await?;
        // Without a database the run goes, also when the request is cancelled.
        let _gone = (!self.durable).then(|| Gone { book: self.book, tenant: &who.tenant, id: run.id.clone() });
        self.drive(who, agent, run, token, Verdict::Nothing).await
    }

    fn may_approve(&self, who: &Who) -> bool {
        !self.settings.approve.is_empty() && who.may(Some(&self.settings.approve))
    }

    /// The run, for its user or for someone who may approve.
    pub(crate) async fn seen(&self, who: &Who, id: &str) -> Result<Run, Error> {
        let run = self.book.get(&who.tenant, id).await?.ok_or_else(no_run)?;
        // Someone who approves sees the runs that wait or were answered, no others.
        let open = matches!(run.state, State::Waiting | State::Approved | State::Declined);
        if run.user == who.user || (open && self.may_approve(who)) { Ok(run) } else { Err(no_run()) }
    }

    /// Lets a run of this user go on, with the rights this user has now.
    pub(crate) async fn resume(&self, who: &Who, agent: &Agent, mut run: Run, token: &str) -> Result<Run, Error> {
        if run.user != who.user {
            return Err(forbidden("Only the user of a run lets it go on, with their own rights."));
        }
        if self.busy.has(who) {
            return Err(conflict("A tool of your agent runs now. Try again when it has ended."));
        }
        let lease = agent.seconds + 30;
        let order: &[Claim] = match run.state {
            State::Approved => &[Claim::Yes, Claim::Late],
            State::Declined => &[Claim::No],
            State::Waiting => &[Claim::Late],
            State::Running => &[Claim::Dead],
            State::Done | State::Stopped | State::Failed => return Ok(run),
        };
        for &claim in order {
            if !self.book.claim(&who.tenant, &run, claim, token, lease).await? {
                continue;
            }
            let said = match claim {
                Claim::Yes => Verdict::Yes(std::mem::take(&mut run.digest)),
                Claim::No => Verdict::No,
                Claim::Late | Claim::Dead => Verdict::Nothing,
            };
            run.digest.clear();
            run.state = State::Running;
            return self.drive(who, agent, run, token, said).await;
        }
        // Not to be taken: it waits still, or another request has it.
        Ok(run)
    }

    /// Records a yes or a no to exactly the call that `approval` names.
    pub(crate) async fn decide(&self, who: &Who, id: &str, approval: &str, yes: bool) -> Result<Run, Error> {
        if who.limited {
            return Err(forbidden("A limited credential, such as an API key, cannot approve."));
        }
        if self.busy.has(who) {
            return Err(conflict("No approval is taken while a tool of your agent runs."));
        }
        let run = self.seen(who, id).await?;
        let right = run.state == State::Waiting && run.digest == approval && !approval.is_empty();
        let seconds = self.settings.approval_minutes * 60;
        if !right || !self.book.decide(&who.tenant, id, approval, yes, seconds).await? {
            return Err(conflict("This approval is not open: it was used, has ended or was for other arguments."));
        }
        trace::decided(self.doors.journal(), &run, yes);
        self.seen(who, id).await
    }

    pub(crate) async fn waiting(&self, who: &Who) -> Result<Vec<Run>, Error> {
        let user = (!self.may_approve(who)).then_some(who.user.as_str());
        self.book.waiting(&who.tenant, user).await
    }

    /// Also the runs whose answer never reached the client.
    pub(crate) async fn unfinished(&self, who: &Who) -> Result<Vec<Run>, Error> {
        self.book.unfinished(&who.tenant, &who.user).await
    }

    /// Removes a run of the caller that has ended.
    pub(crate) async fn forget(&self, who: &Who, id: &str) -> Result<(), Error> {
        if self.busy.has(who) {
            return Err(conflict("Nothing is removed while a tool of your agent runs."));
        }
        let run = self.book.get(&who.tenant, id).await?.filter(|run| run.user == who.user).ok_or_else(no_run)?;
        if !matches!(run.state, State::Done | State::Stopped | State::Failed) {
            return Err(conflict("This run has not ended. Stop it first."));
        }
        if self.book.remove(&who.tenant, id, &who.user).await? { Ok(()) } else { Err(no_run()) }
    }

    pub(crate) async fn stop(&self, who: &Who, id: &str) -> Result<bool, Error> {
        let stopped = self.book.stop(&who.tenant, id, &who.user).await?;
        if let Some(journal) = self.doors.journal().filter(|_| stopped) {
            // Read only when runs are shown: the agent of a run that waits.
            if let Some(run) = self.book.get(&who.tenant, id).await? {
                trace::stopped(journal, &run);
            }
        }
        Ok(stopped)
    }
}
