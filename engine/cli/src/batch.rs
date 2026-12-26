//! Several runs of module commands, one after the other: the order, when to stop,
//! and what to say at the end. The caller only runs the job that `next` gives and
//! reports the answer to `done`.

/// One run of a command for one entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Job {
    /// The name in the output, such as `[db.logs]`.
    pub label: String,
    pub service: String,
    /// `""` for the section itself.
    pub entry: String,
    pub words: Vec<String>,
    /// The words that only look, for after an earlier job waits. Empty: none.
    pub preview: Vec<String>,
}

/// The answer that lets the next job run: done.
const DONE: i64 = 0;
/// Waits for the developer; nothing was changed.
const WAITS: i64 = 3;
/// Go on, and show the text as a warning.
const WARNS: i64 = 4;

/// What to print for one answer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// True for standard error.
    pub error: bool,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Batch {
    jobs: Vec<Job>,
    at: usize,
    /// A command that the developer named for one entry: its text and exit code as
    /// they are.
    plain: bool,
    done: Vec<String>,
    failed: Option<String>,
    looking: bool,
    code: i64,
}

impl Batch {
    /// Runs the jobs in order and stops at the first that fails.
    #[must_use]
    pub fn new(jobs: Vec<Job>) -> Self {
        Self { jobs, ..Self::default() }
    }

    /// One job, printed as the module answers it.
    #[must_use]
    pub fn plain(job: Job) -> Self {
        Self { jobs: vec![job], plain: true, ..Self::default() }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// The service, the entry and the words of the next run, or None at the end.
    #[must_use]
    pub fn next_run(&self) -> Option<(String, String, Vec<String>)> {
        if self.failed.is_some() && !self.looking {
            return None;
        }
        let job = self.jobs.get(self.at)?;
        let words = if self.looking { &job.preview } else { &job.words };
        Some((job.service.clone(), job.entry.clone(), words.clone()))
    }

    /// Takes the answer of the job that `next_run` gave.
    pub fn done(&mut self, code: i64, text: &str) -> Output {
        let Some(job) = self.jobs.get(self.at) else {
            return Output::default();
        };
        let label = job.label.clone();
        self.at += 1;
        let mut shown = String::new();
        if !text.is_empty() {
            if !self.plain {
                shown = format!("{label}\n");
            }
            shown.push_str(text);
            if !self.plain && !shown.ends_with('\n') {
                shown.push('\n');
            }
        }
        let error = code != DONE;
        if self.looking {
            self.skip_without_preview();
        } else if code == DONE || code == WARNS {
            self.done.push(label);
        } else {
            self.code = code;
            self.failed = Some(label);
            // What the others would need is shown too, without changing them.
            self.looking = code == WAITS && !self.plain;
            self.skip_without_preview();
        }
        Output { error, text: shown }
    }

    fn skip_without_preview(&mut self) {
        while self.looking && self.jobs.get(self.at).is_some_and(|job| job.preview.is_empty()) {
            self.at += 1;
        }
    }

    /// The exit code: 0, or 1 when a job failed. A plain command keeps its code.
    #[must_use]
    pub fn exit(&self) -> i32 {
        match self.failed {
            None => 0,
            Some(_) if self.plain => i32::try_from(self.code).unwrap_or(1),
            Some(_) => 1,
        }
    }

    /// With several entries, after a failure: which are done, which failed and
    /// which were not reached.
    #[must_use]
    pub fn summary(&self) -> String {
        let Some(failed) = &self.failed else {
            return String::new();
        };
        if self.jobs.len() < 2 {
            return String::new();
        }
        let list = |labels: Vec<&str>| if labels.is_empty() { "none".to_owned() } else { labels.join(", ") };
        let after = self.jobs.iter().skip_while(|job| job.label != *failed).skip(1);
        format!(
            "stopped. done: {}; failed: {failed}; not reached: {}\n",
            list(self.done.iter().map(String::as_str).collect()),
            list(after.map(|job| job.label.as_str()).collect()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Batch, Job};

    fn job(label: &str, preview: bool) -> Job {
        Job {
            label: format!("[{label}]"),
            service: "db.command/1".into(),
            entry: label.into(),
            words: vec!["migrate".into()],
            preview: if preview { vec!["migrate".into(), "--plan".into()] } else { Vec::new() },
        }
    }

    fn three(preview: bool) -> Batch {
        Batch::new(["a", "b", "c"].map(|name| job(name, preview)).into())
    }

    #[test]
    fn jobs_run_in_order_and_each_text_is_named() {
        let mut batch = three(true);
        for name in ["a", "b", "c"] {
            assert_eq!(batch.next_run().expect("a job").1, name);
            let out = batch.done(0, "ok");
            assert_eq!((out.error, out.text), (false, format!("[{name}]\nok\n")));
        }
        assert!(batch.next_run().is_none());
        assert_eq!((batch.exit(), batch.summary()), (0, String::new()));
    }

    #[test]
    fn a_warning_goes_on() {
        let mut batch = three(false);
        assert!(batch.done(4, "warning: x").error);
        assert_eq!(batch.next_run().expect("goes on").1, "b");
        assert_eq!(batch.done(0, ""), super::Output::default());
        batch.done(0, "");
        assert_eq!(batch.exit(), 0);
    }

    #[test]
    fn the_first_failure_stops_and_says_what_is_left() {
        let mut batch = three(true);
        batch.done(0, "");
        batch.done(1, "error: broken");
        assert!(batch.next_run().is_none());
        assert_eq!(batch.exit(), 1);
        assert_eq!(batch.summary(), "stopped. done: [a]; failed: [b]; not reached: [c]\n");
    }

    #[test]
    fn after_one_that_waits_the_others_are_only_looked_at() {
        let mut batch = three(true);
        batch.done(3, "needs a yes");
        for name in ["b", "c"] {
            let (_, entry, words) = batch.next_run().expect("looked at");
            assert_eq!((entry.as_str(), words.len()), (name, 2));
            batch.done(3, "needs a yes too");
        }
        assert!(batch.next_run().is_none());
        assert_eq!(batch.exit(), 1);
        assert_eq!(batch.summary(), "stopped. done: none; failed: [a]; not reached: [b], [c]\n");
    }

    #[test]
    fn jobs_without_a_preview_are_not_run_after_a_stop() {
        let mut batch = three(false);
        batch.done(3, "behind");
        assert!(batch.next_run().is_none());
    }

    #[test]
    fn a_plain_command_keeps_its_text_and_code() {
        let mut batch = Batch::plain(job("a", true));
        let out = batch.done(3, "text");
        assert_eq!((out.text.as_str(), out.error), ("text", true));
        assert!(batch.next_run().is_none());
        assert_eq!((batch.exit(), batch.summary()), (3, String::new()));
    }
}
