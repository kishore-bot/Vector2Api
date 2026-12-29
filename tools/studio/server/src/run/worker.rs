//! One thread that runs one job at a time. A newer job ends the running one and
//! the ones that wait: the newest wins.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{self, Sender};
use std::thread;

pub struct Worker<Job> {
    jobs: Sender<(u64, Job)>,
    newest: Arc<AtomicU64>,
}

impl<Job: Send + 'static> Worker<Job> {
    /// `work` gets the job and a question: has a newer one come?
    pub fn new(mut work: impl FnMut(Job, &dyn Fn() -> bool) + Send + 'static) -> Self {
        let (jobs, waiting) = mpsc::channel::<(u64, Job)>();
        let newest = Arc::new(AtomicU64::new(0));
        let seen = newest.clone();
        thread::spawn(move || {
            while let Ok((number, job)) = waiting.recv() {
                let old = || seen.load(SeqCst) != number;
                if !old() {
                    work(job, &old);
                }
            }
        });
        Self { jobs, newest }
    }

    pub fn give(&self, job: Job) {
        let number = self.newest.fetch_add(1, SeqCst) + 1;
        let _ = self.jobs.send((number, job));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::Worker;

    #[test]
    fn the_newest_job_wins() {
        let (ran, seen) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let worker = Worker::new(move |job: u8, old: &dyn Fn() -> bool| {
            if job == 1 {
                let _ = wait.recv_timeout(Duration::from_secs(5));
            }
            let _ = ran.send((job, old()));
        });
        worker.give(1);
        std::thread::sleep(Duration::from_millis(100));
        worker.give(2);
        worker.give(3);
        go.send(()).expect("go");
        assert_eq!(seen.recv().expect("first"), (1, true));
        assert_eq!(seen.recv().expect("last"), (3, false));
    }
}
