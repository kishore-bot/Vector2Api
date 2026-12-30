//! Which templates there are, and the versions that they give.

use std::collections::HashSet;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use super::Given;
use super::job::{One, Zero, build_one, build_zero, fork};
use crate::choose;
use crate::dev::Plan;
use crate::report::Record;
use crate::version::Version;
use crate::watch::{Change, stamp};

/// A template that is being made.
enum Job {
    Zero(JoinHandle<Result<Zero, String>>),
    /// With the hot files it was asked for, and the changes since then, which
    /// may make it useless.
    One(JoinHandle<Result<One, String>>, Vec<String>, Vec<Change>),
}

#[derive(Default)]
pub struct Templates {
    zero: Option<Arc<Mutex<Zero>>>,
    one: Option<One>,
    job: Option<Job>,
    /// Why there is no template, and the modules the app had then. A change of
    /// these tries again.
    off: Option<(String, HashSet<String>)>,
    /// The modules of the app when the first template was asked for.
    off_names: HashSet<String>,
    /// The hot files of a second template that failed.
    failed: Vec<String>,
}

impl Templates {
    /// Files changed: a template that holds one of them is of no use any more.
    pub fn changed(&mut self, changes: &[Change]) {
        if self.one.as_ref().is_some_and(|one| !choose::still_good(changes, &one.held)) {
            self.one = None;
        }
        if let Some(Job::One(_, _, since)) = &mut self.job {
            since.extend_from_slice(changes);
        }
        self.failed.clear();
    }

    /// A version for these changes, or why it has to be a fresh process.
    pub async fn version(&mut self, changes: &[Change]) -> Result<Given, String> {
        if self.job.as_ref().is_some_and(Job::is_finished) {
            self.finish().await;
        }
        let Some(shared) = self.zero.clone() else {
            return Err(match &self.off {
                Some((why, _)) => why.clone(),
                None => "the fast reload was not ready yet".into(),
            });
        };
        let mut zero = shared.lock().await;
        let outdated = zero.stamps.iter().find(|(path, then)| stamp(path) != *then);
        let why = match (outdated, choose::shadows(changes, &zero.names)) {
            (Some((path, _)), _) => Some(format!("a package or library changed: {}", path.display())),
            (None, Some(name)) => Some(format!("{name} is new and hides a library")),
            (None, None) => None,
        };
        if let Some(why) = why {
            self.drop_all();
            return Err(why);
        }
        let usable = self.one.as_ref().is_some_and(|one| {
            choose::still_good(changes, &one.held)
                && one.data.iter().all(|(path, then)| stamp(path) == Some(*then))
        });
        let (made, held) = match &mut self.one {
            Some(one) if usable => (fork(&mut one.peer, &one.reaps).await, one.held.len()),
            _ => {
                self.one = None;
                let reaps = zero.reaps.clone();
                (fork(&mut zero.peer, &reaps).await, 0)
            }
        };
        match made {
            Ok((process, mut peer)) => {
                peer.tell("version").await;
                Ok(Given {
                    version: Version::forked(process, peer),
                    held,
                })
            }
            Err(why) => {
                self.drop_all();
                Err(why)
            }
        }
    }

    /// Makes the templates that are missing, while nothing else happens. It never
    /// ends, and may be given up at any time.
    pub async fn advance(&mut self, plan: &Arc<Plan>, record: &Record, hot: &[String]) {
        loop {
            if self.job.is_some() {
                self.finish().await;
                continue;
            }
            if record.files.is_empty() || plan.full || plan.debug.is_some() {
                break;
            }
            if let Some((_, had)) = &self.off
                && *had != record.had.iter().cloned().collect::<HashSet<_>>()
            {
                self.off = None;
            }
            if self.off.is_some() {
                break;
            }
            match &self.zero {
                None => {
                    self.off_names = record.had.iter().cloned().collect();
                    let made = tokio::spawn(build_zero(plan.clone(), record.clone()));
                    self.job = Some(Job::Zero(made));
                }
                Some(zero) if self.one.is_none() && !hot.is_empty() && self.failed != hot => {
                    let made = tokio::spawn(build_one(zero.clone(), record.clone(), hot.to_vec()));
                    self.job = Some(Job::One(made, hot.to_vec(), Vec::new()));
                }
                Some(_) => break,
            }
        }
        std::future::pending::<()>().await;
    }

    /// Waits for the job and takes its result. Giving up the wait keeps the job.
    async fn finish(&mut self) {
        match &mut self.job {
            Some(Job::Zero(made)) => {
                let made = made.await;
                self.job = None;
                match made.unwrap_or_else(|error| Err(error.to_string())) {
                    Ok(zero) => self.zero = Some(Arc::new(Mutex::new(zero))),
                    Err(why) => {
                        println!("no fast reload: {why}");
                        self.off = Some((why, std::mem::take(&mut self.off_names)));
                    }
                }
            }
            Some(Job::One(made, hot, since)) => {
                let made = made.await;
                let (hot, since) = (std::mem::take(hot), std::mem::take(since));
                self.job = None;
                match made.unwrap_or_else(|error| Err(error.to_string())) {
                    Ok(one) if since.is_empty() || choose::still_good(&since, &one.held) => {
                        self.one = Some(one);
                    }
                    Ok(_) => {}
                    Err(why) => {
                        println!("reload starts from the libraries: {why}");
                        self.failed = hot;
                    }
                }
            }
            None => {}
        }
    }

    fn drop_all(&mut self) {
        self.one = None;
        self.zero = None;
        // A second template that is being made belongs to the old first one.
        self.job = None;
    }
}

impl Job {
    fn is_finished(&self) -> bool {
        match self {
            Self::Zero(made) => made.is_finished(),
            Self::One(made, ..) => made.is_finished(),
        }
    }
}
