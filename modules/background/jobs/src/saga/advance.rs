//! Moves a saga on when the job of its step or undo has ended, in the same
//! transaction: the next step, the undos in reverse order, or the stop for a
//! person.

use serde_json::{Map, Value};
use v2_db_use::Row;
use v2_sdk::Error;

use crate::add::{NewJob, add, refused};
use crate::core::Core;
use crate::follow::Ended;
use crate::ids;
use crate::registry::Registry;
use crate::run::port::End;
use crate::saga::Saga;
use crate::state::{SAGA_DONE, SAGA_RUNNING, SAGA_STUCK, SAGA_UNDOING, SAGA_UNDONE};
use crate::store::sagas::*;
use crate::store::tables::{ERROR, ID, INPUT, LIMITED, MESSAGE, NAME, PERMS, STATE, TENANT, USER};

/// The most bytes of the answers that a saga keeps.
const MOST_ANSWERS: usize = 64 * 1024;
/// How long a job of a changed saga waits before it is looked at again.
const CHANGED_PAUSE: i64 = 60;
/// The classes of the errors of a saga.
const CHANGED: &str = "SagaChanged";
const MOVED: &str = "SagaMoved";
const TOO_LARGE: &str = "AnswerTooLarge";

/// What an error says: its class and its text.
type Failure = (String, String);

pub(crate) fn changed_text(name: &str) -> String {
    format!(
        "the steps of the saga {name} are not those it was started with (renamed, moved, added or removed). \
         Put them back until it has ended"
    )
}

/// Starts the job of a step or undo and gives what the saga row keeps of it.
pub(crate) struct Sent {
    pub(crate) job: String,
    pub(crate) call: String,
    pub(crate) input: String,
    pub(crate) tries: i64,
}

/// The values that the parameters of the job ask for, from the input of the saga
/// and the answers.
pub(crate) fn job_for(
    registry: &Registry,
    name: &str,
    input: &Map<String, Value>,
    answers: &Map<String, Value>,
) -> Result<(Sent, i64), Error> {
    let job = registry.get(name).ok_or_else(|| refused(format!("{name} is no job of this app")))?;
    let given: Map<String, Value> = job
        .parameters
        .iter()
        .filter_map(|key| input.get(key).or_else(|| answers.get(key)).map(|value| (key.clone(), value.clone())))
        .collect();
    let sent = Sent {
        job: ids::member()?,
        call: job.name.clone(),
        input: Value::Object(given).to_string(),
        tries: job.retries + 1,
    };
    Ok((sent, job.priority))
}

/// A saga as its row says it.
struct Running {
    id: String,
    name: String,
    state: i32,
    step: usize,
    job: String,
    input: Map<String, Value>,
    answers: Map<String, Value>,
    error: Option<Failure>,
    row: Row,
}

fn object(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).unwrap_or_default()
}

fn running(row: Row) -> Result<Running, Error> {
    let class: Option<String> = row.get(ERROR)?;
    let text: Option<String> = row.get(MESSAGE)?;
    Ok(Running {
        id: row.get(ID)?,
        name: row.get(NAME)?,
        state: i32::try_from(row.get::<i64>(STATE)?).unwrap_or(SAGA_STUCK),
        step: usize::try_from(row.get::<i64>(STEP)?).unwrap_or(0),
        job: row.get(JOB)?,
        input: object(&row.get::<String>(INPUT)?),
        answers: object(&row.get::<String>(ANSWERS)?),
        error: class.map(|class| (class, text.unwrap_or_default())),
        row,
    })
}

impl Running {
    fn open(&self) -> bool {
        matches!(self.state, SAGA_RUNNING | SAGA_UNDOING)
    }

    fn defined<'a>(&self, registry: &'a Registry) -> Result<Option<&'a Saga>, Error> {
        let shape: String = self.row.get(SHAPE)?;
        Ok(registry.saga(&self.name).filter(|saga| saga.shape == shape))
    }

    /// The job of `name` becomes the job of the saga. `given` are the answers
    /// that its input is taken from.
    async fn send(
        &self,
        core: &Core,
        transaction: i64,
        name: &str,
        (state, step): (i32, usize),
        given: &Map<String, Value>,
    ) -> Result<(), Error> {
        let registry = core.registry().await?;
        let (sent, priority) = job_for(registry, name, &self.input, given)?;
        let permissions: String = self.row.get(PERMS)?;
        let job = NewJob {
            name: sent.call.clone(),
            tenant: self.row.get(TENANT)?,
            user: self.row.get(USER)?,
            permissions: permissions.split_whitespace().map(str::to_owned).collect(),
            limited: self.row.get(LIMITED)?,
            input: sent.input.clone().into_bytes(),
            after: 0.0,
            key: None,
            tries: sent.tries,
            priority,
            scheduled: false,
            binary: false,
            id: Some(sent.job.clone()),
            internal: true,
        };
        add(core, Some(transaction), job).await?;
        let (class, text) = self.error.as_ref().map(|(class, text)| (class.as_str(), text.as_str())).unzip();
        let values = [
            self.id.as_str().into(),
            i64::from(self.state).into(),
            self.job.as_str().into(),
            i64::from(state).into(),
            i64::try_from(step).unwrap_or(0).into(),
            sent.job.into(),
            sent.call.into(),
            sent.input.into(),
            sent.tries.into(),
            Value::Object(self.answers.clone()).to_string().into(),
            class.into(),
            text.into(),
        ];
        core.run_in(Some(transaction), SAGA_MOVE, &values).await?.count()?;
        Ok(())
    }

    async fn finish(&self, core: &Core, transaction: i64, state: i32) -> Result<(), Error> {
        let (class, text) = self.error.as_ref().map(|(class, text)| (class.as_str(), text.as_str())).unzip();
        let values = [
            self.id.as_str().into(),
            i64::from(self.state).into(),
            self.job.as_str().into(),
            i64::from(state).into(),
            Value::Object(self.answers.clone()).to_string().into(),
            self.id.as_str().into(),
            class.into(),
            text.into(),
        ];
        core.run_in(Some(transaction), SAGA_END, &values).await?.count()?;
        Ok(())
    }

    /// The saga waits for a person.
    async fn stop(&self, core: &Core, transaction: i64, class: &str, text: &str) -> Result<(), Error> {
        core.warn(&format!("jobs: the saga {} {} stopped for a person: {class}. See `vector2 jobs sagas`", self.name, self.id));
        let values = [
            self.id.as_str().into(),
            i64::from(self.state).into(),
            self.job.as_str().into(),
            i64::from(SAGA_STUCK).into(),
            Some(class).into(),
            Some(text).into(),
        ];
        core.run_in(Some(transaction), SAGA_STOP, &values).await?.count()?;
        Ok(())
    }

    /// Undoes the latest of the first `count` steps that can be undone. With
    /// none left the saga has ended.
    async fn undo(
        &self,
        core: &Core,
        transaction: i64,
        saga: &Saga,
        count: usize,
        given: &Map<String, Value>,
    ) -> Result<(), Error> {
        let next = saga.steps.iter().take(count).enumerate().rev();
        match next.filter_map(|(place, step)| Some((place, step.undo.as_ref()?))).next() {
            Some((place, undo)) => self.send(core, transaction, undo, (SAGA_UNDOING, place), given).await,
            None => self.finish(core, transaction, SAGA_UNDONE).await,
        }
    }

    /// The step succeeded with `answer`.
    async fn step_done(
        &mut self,
        core: &Core,
        transaction: i64,
        saga: &Saga,
        answer: Option<&[u8]>,
    ) -> Result<(), Error> {
        let Some(step) = saga.steps.get(self.step) else { return Ok(()) };
        let answer = answer.and_then(|body| serde_json::from_slice(body).ok()).unwrap_or(Value::Null);
        let mut with = self.answers.clone();
        with.insert(step.method.clone(), answer);
        if Value::Object(with.clone()).to_string().len() > MOST_ANSWERS {
            // The step did run, so it is undone too. Its undo gets the answer,
            // which is not kept.
            self.error = Some((
                TOO_LARGE.to_owned(),
                format!("the answers of the steps are over {MOST_ANSWERS} bytes at {}. Return an id", step.method),
            ));
            return self.undo(core, transaction, saga, self.step + 1, &with).await;
        }
        self.answers = with;
        match saga.steps.get(self.step + 1) {
            Some(next) => {
                let at = (SAGA_RUNNING, self.step + 1);
                self.send(core, transaction, &next.job, at, &self.answers).await
            }
            None => self.finish(core, transaction, SAGA_DONE).await,
        }
    }
}

/// Called for the job `id` that will not run again. No saga: nothing to do.
pub(crate) async fn ended(core: &Core, transaction: i64, id: &str, ended: Ended<'_>) -> Result<(), Error> {
    let rows = core.run_in(Some(transaction), SAGA_LOCK, &[id.into()]).await?.rows()?;
    let Some(row) = rows.into_iter().next() else { return Ok(()) };
    let mut found = running(row)?;
    if !found.open() {
        return Ok(());
    }
    let registry = core.registry().await?;
    let Some(saga) = found.defined(registry)? else {
        return found.stop(core, transaction, CHANGED, &changed_text(&found.name)).await;
    };
    let undoing = found.state == SAGA_UNDOING;
    match ended {
        Ended::Done(answer) if !undoing => found.step_done(core, transaction, saga, answer).await,
        Ended::Done(_) => found.undo(core, transaction, saga, found.step, &found.answers).await,
        Ended::Dead { class, text } if !undoing => {
            found.error = Some((class.to_owned(), text.to_owned()));
            found.undo(core, transaction, saga, found.step, &found.answers).await
        }
        // An undo is never passed over.
        Ended::Dead { class, text } => found.stop(core, transaction, class, text).await,
    }
}

/// Before the job of a saga runs. Some: it ends this way instead.
pub(crate) async fn gate(core: &Core, id: &str) -> Result<Option<End>, Error> {
    let rows = core.run(SAGA_OF_JOB, &[id.into()]).await?.rows()?;
    let found = rows.into_iter().next().map(running).transpose()?;
    let Some(found) = found.filter(Running::open) else {
        // Run again by hand after the saga went on: it must not have an effect.
        let text = "the saga is not at this job. A stopped one goes on with `vector2 jobs sagas retry`";
        return Ok(Some(End::Dead { class: MOVED.to_owned(), text: text.to_owned() }));
    };
    if found.defined(core.registry().await?)?.is_some() {
        return Ok(None);
    }
    // Other code, such as during a deploy, may have the steps: the job waits.
    let text = changed_text(&found.name);
    core.warn_rarely("saga_changed", &format!("jobs: {text}"));
    let error = Some((CHANGED.to_owned(), text));
    Ok(Some(End::Again { after: CHANGED_PAUSE, back: true, unran: true, error }))
}
